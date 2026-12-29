# Compatibility

ART only moves forward. When a release changes a format, a schema or an
identifier, users and data repositories migrate or rebuild; ART adds no
compatibility layer for earlier releases. Published records keep their meaning
through every change.

## Releases may break

A release may change the record schema, the CLI, the SQLite layouts and the
identifiers. The "Upgrading" part of its [changelog](../CHANGELOG.md) section
states what changes and how data moves forward. There is no downgrade path: once
a data repository has moved to a format, an older ART is not expected to read it.

## Upgrades move forward

The derived SQLite cache is disposable: ART rebuilds it from the JSONL source of
truth (`art sync rebuild`), so a new cache layout costs a rebuild and nothing
else. Where a change needs more than a rebuild, the release notes of that version
state the steps. No release has to read or write the format of the release before
it.

## The pinned release is checked, not enforced

A data repository [pins the release](cli-design.md#pinned-release) that its CI
validates with. `art report doctor`, `art run start` and `art publish` report a
build that differs from the pin, and run anyway: CI still checks what is
published, and refusing would only leave finished records on the local disk.
Moving the pin to a new release is a change to the data repository, reviewed like
any other.

## Run handoff and retrospective registration

Upgrade all worktree writers, reporting tools, validators and the pinned
data-repository version before using `run handoff` or `run backfill`.
An older writer can ignore a private pending ticket. Finish any interrupted
transfer with the same build and evidence before switching builds.
Earlier readers can reject the additive v3 `execution_evidence` variants
`run_registration` and `backfill_import`. Publish a predecessor first or
include it with the successor. Run `art sync rebuild` for SQLite layout 55.
No source logs, private receipts or old cache are needed for replay.
New ordinary backfill imports require one matching session from the
adapter after selection. A conflicting selector, a different native
session, or an adapter unable to establish the session blocks the write.
The session evidence is transient. No event or receipt format changes.
Rebuilding cannot reconstruct private source selection or correct a
previously published attribution. Ordinary Runs and guarded host imports
keep their own selection rules.

A reader can add timing fields and diagnostics to existing Runs without
rewriting their starts or assigning earlier work a retrospective identity.
Legacy files retain their original lifecycle and metric values. Rebuilding
can change observation counts, spans and late-registration diagnostics.
Direct Claude Code transcript requests now count. A later Desktop metadata
revision leaves the request count unchanged. Earlier caches could omit
native Codex process meter requests from timing until another update.
Layout 55 samples all affected Runs after meter reconciliation. Requests
without source timestamps add no timed observations or duration.
A retrospective Run reports
registration elapsed time separately and omits administrative duration
from work totals. Keep corrections in the original
evidence stream. Baseline validation rejects a new registration on a
published Run. Incremental Rust callers must send the registration with
its new start, task and any output link. Include its predecessor in that
batch or commit it first. Rust callers constructing `RunListRow` must
supply `timing` and exhaustive matches on `ExecutionFact` must handle
`RunRegistration` and `BackfillImport`. Check `Timing::backfill_coverage`
for verified and unverified record counts. A bound import follows the exact
measurements it covers in the same Run. Existing evidence without a
receipt stays readable as unverified. No private source is needed to
rebuild. To collect new log data, present the original registered lines.

## Metric coverage and end declarations

Upgrade report readers, validation jobs and the data repository's pinned ART
version before publishing v3 `run_ended` records with `tool_gaps` or direct
`desktop_usage` revisions with `missing_compaction_responses`. Older builds
can reject the new fields or miss their meaning. Skip publication until all
consumers can read and validate them. Event IDs and the schema version are
unchanged. No other event is required to end a Run.

Rebuild the derived SQLite cache with `art sync rebuild` (layout 55). No raw
logs, pending files or earlier caches are needed for replay. Existing v3 files
without the array remain valid. A historical `missing_response_records` can
cover more than one kind of missing work. A later tool result cannot cancel
it. An unscoped `unresolved_tool_results` or `pending_tool_result` also
survives. Preserve published files and v1 link digests. The original
missing-usage rule still supplies the v1 whole-Run binding. Changes to current
coverage, including resolving the last named attempt, do not enter that digest.

`TelemetryDb::ingest_events` checks tool evidence against the combined
batch and stored records before committing. For hosted tools supply the
original request and hosted membership, or the matching Codex meter
evidence, alongside or before the attempt. A hosted root must match its
declared runtime. A Codex CLI meter cannot authenticate a T3 tool even
when both use Codex. A later declaration that conflicts with an existing
tool rejects the new batch. Previously accepted incomplete batches can now
fail. Rebuild from the complete published Run files. A Desktop supplement
alone cannot establish a call before a scoped end.

The cache remembers the complete original scoped end by digest. An exact
replay writes zero events, even after a later result. Reusing its ID for
a different declaration returns `conflicting_run_end` and rolls back the
whole batch. The same applies when only one of the two ends has a scope.
Two historical unscoped ends keep the previous ID-only replay rule.

Direct Desktop usage revisions from `codex-desktop-0.4` enumerate missing
compaction responses by opaque source-scoped identity. Each revision
replaces the set, even when the selected token usage stays the same.
If a Run also has older sources with only a reason, they contribute one
additional gap together. Two known missing responses plus those older
sources mean at least three. Rebuilding cannot recover the identities.
Reimport each original range from the native file to append a new
revision. A matching response outside the range can clear its
gap without adding its tokens to that range. Keep the original markers.
A missing or replaced reference to an outstanding response makes the
reimport fail with `ambiguous_usage_overlap`.

A Desktop usage revision is immutable. Replaying the same record from
another producer writes zero events. Reusing a revision ID with different
evidence returns `conflicting_desktop_usage` from `TelemetryDb::ingest_events`
and rolls back the whole batch. The missing identities must agree even
when the counts match or one set is empty. A 0.4 record cannot reuse the
revision ID of a 0.3 record. Rebuilds check every revision, including
those superseded by later evidence.

Old reports can show fewer duplicate codes, additional gaps from guarded
attempts and clearer missing or partial tool times. An open Run keeps
its initial tool and usage gaps. Repeated snapshots count a missing
compaction response once per Run. Different responses count separately.
An uncovered Run without usage can change a task, breakdown or comparison
total to a bound. The `member_work.assigned` subtotal can remain known
while `member_work.total_tokens` is null and per-acceptance token and
cost rates are lower bounds. Missing Run API readings can clear
`run_api_duration_ms` while preserving `observed_run_api_duration_ms`.
Comparison rows with `member_scope` use the new
`member_work.analysis.model_quality` for the effective sample. The
`included` fields keep their historical whole-Run scope. For analysis use
[`metric_coverage`](cli-design.md#effective-coverage). The existing top-level
counts and timing fields keep their wire types, including legacy numeric zero
when no tool timing was available. Readers that validate exact JSON shapes
must allow the new report fields and new end receipt counts. Rust code
constructing `EventPayload::RunEnded` must supply `tool_gaps` (use
`Vec::new()` for an unscoped historical end). For
`EventPayload::DesktopUsage`, supply `missing_compaction_responses` as a
sorted, distinct `Vec<PublicAnchor>`. Use an empty vector when no responses
are missing or an old record has only a reason. The Claude transcript
`Pending` type adds a `forced_tools` count within the existing `forced` total.
The count is omitted from JSON. Include `model_quality` when constructing
member `Analysis` values. Update exhaustive patterns, report
literals and uses of `DoctorReport` requiring `Eq`. Estimates in USD now
make that report `PartialEq` only.

## Hosted execution declarations

Version 0.11.0 cannot validate T3 Code Desktop or read the new
`execution_evidence` event. Upgrade readers and validators, then move the
data repository pin before publishing either change. Rebuild the local
projection for layout 55. Writers refresh the derived claim catalog at
version 21. Released v3 events, their identities and v1 link
bindings require no migration. A Run without an explicit root declaration
keeps that field absent. Its models and file formats cannot establish the
missing declaration.

Guarded Codex revert suffixes add a response-based record key and
`hosted_member.history`. Existing ordinal records keep their keys.
Readers must also understand `planner_usage` and the optional inventory
`supersedes` reference. These changes preserve the event schema version
and require coordinated reader upgrades. Neither a private launch version
nor the development binary's package version alone proves support.
Verify advertised versions, validate the combined repository against
its base and rebuild before upgrading writers. See
[the mixed-data checks](acceptance-188.md#upgrade-and-privacy).

A v3 `member_change` preserves the original owner, event IDs and
`task_linked` history. Readers without this fact need an upgrade before
sharing data. Existing Run reports keep their whole-Run fields. Render
`member_work` separately and omit the Run-detail extension when there
are no members. A historical multi-item Run has no implicit split.
Validation, rebuild and publication reject conflicting successors and
missing delegated endpoints. For files with corrections use the
[whole-file preview](cli-design.md#publication-art-publish) before pushing.

The new v3 `work_result` and `gemini_response` facts require updated
readers even for ended Runs. They do not replace native measurements.
The member phase `repair` leaves the role on the original Run intact.
A later verification by the same native child, T3 delegate or T3 root
can become a self-check even after a partial registration or label
withdrawal. Active repair links to specific requests on a shared Run
still establish participation. This can remove an independent pass
without changing the verdict or allocating shared costs. This also
covers the default pool and a delegated identity verified after import.
A withdrawn task assignment remains unresolved for its last recipients
and the original Run links until the next assignment. This can expose a
lower bound in a comparison even for a previously unlinked recipient.
If the last contributor moves to another task, summary and detailed
views of the original task still count its detached evidence.
Comparisons include native tool result start and end times. A Run can
move to the entry boundary and a result at or past the exclusive cutoff
invalidates the snapshot.
Keep legacy `observed`, `plan_deviation` and Run totals for reproducibility.
Use the member analysis and its coverage when comparing hosted work.
A provider gap can reduce pricing coverage even when an old model label
had a price. Keep the registry, pricelist, manifest and frozen input fixed
when reproducing a comparison. Rebuilding the cache cannot recover facts
that were absent from a historical snapshot.

Only a T3 Run accepts `hosted_member` facts. Each native request needs
one matching fact in that Run. Importing an unbound file, reassigning
a native record to another owner, or admitting a second meter on a reserved Codex
thread fails validation. Old records get no inferred agent or runtime.
An explicit modern Codex `session_meta.session_id` enables separate
session and thread checks. Legacy metadata with only `id` keeps its
original interpretation. An incompatible late header fails the read.

The independent request counts in reports are read-time projections.
Older records can establish observed members even when no independent
manifest exists. Keep the exact count unknown in that case. For example,
a direct log with 37 requests can still have `single_model_requests=37`,
top-level `request_count_known=true` and compact `count=37`. The default
task display shows 37 observed and an unknown total. Its JSON counterpart
is `request_coverage`, where `exact_request_count` is null and the nested
`request_count_known` is false. Task reports and `report doctor` also
surface missing assignments and unknown agents on historical members.
Rebuilding preserves the native readings and cannot infer these links.

The development reader accepts three additional v3 `execution_evidence`
facts for T3 Runs. They are `run_inventory`, `codex_sampling` and
`openai_response`. Rebuild earlier development caches even if no new
facts have arrived. The reader never upgrades `raw_model_id` to provider
evidence. For a bound request, an estimate or model cost group that
previously used the native label can now be unknown. Its original label
remains in legacy cohort comparisons. Direct imports keep their prior
pricing rules. The documented [independent evidence procedure](cli-design.md#independent-request-evidence)
requires a compatible writer, reader and validator.

The development reader also accepts v3 `outcome` facts. Upgrade the
writer, validator and reporting tools together before appending them.
The private Antigravity launch schema version 2 leaves version 1
request-only imports intact. Older status defaults stay on disk.
Without independent evidence the outcome report treats them as unknown.
Use the same launch version for replays. A new launch version does not
authorize changes to an existing request. Keep legacy tool records
separate when their initiation cannot be verified. The new call
ownership checks apply only to the new attempt records.

Guarded Codex imports can append a `codex_tool_position` observation
for each native initiation. Private versions 1 and 3 remain available.
Version 4 binds a T3 activity item to a numbered Codex root turn.
Check `guarded_import.turn_evidence.compatible_numbered_records` for
the usage reader. Only 0.179.0 and 0.180.0 support sampling and
revert evidence. Code Mode result decoding still requires 0.180.0.
Existing observations retain their meaning. Re-preview the source
before adding newly supported evidence. Require
`guarded_import.native_tools = "scoped_attempts"` on the Codex source. The member projection stores verified thread and position
references. Layout 52 stores admission claims for shared prefixes,
direct and guarded tools, and planner evidence alongside per-task launch
coverage. Rebuild even if you used an earlier development layout.
Direct Desktop imports keep their ordinal keys. An existing ordinal
claim, including a metadata revision, blocks a second owner in either
import order. Revert origins and cycles are checked across Runs. Avoid importing
unverified copies with changed positions. Legacy rows alone cannot
establish a stable native call ID.

The optional `desktop_call` field of `codex_tool_position` holds the
same opaque digest as a direct tool's `native_item_id`. Consumers with
strict field lists must support this field before sharing new records.
Check for `guarded_import.desktop_call = "codex-desktop-tools-1"`.
Rust clients constructing or matching `Fact::CodexToolPosition` must
account for the new `desktop_call: Option<PublicAnchor>` field.
Reading an older locator preserves its original identity. Reimporting
the verified T3 selection into the same Run can append a corroborating
locator without creating another attempt. Rebuilding alone cannot
match moved calls across sources if either side lacks a digest.
One digest can describe only one native attempt within a provider
instance, session and thread. This holds when a later locator supplies
the first digest for an earlier attempt. Conflicting records must be
reconciled with the original source before validation or rebuild.

Version 5 takes an explicit T3 task interval, one ART Run per consecutive
segment and authorized native files. A native restart splits a segment
even when the engine and provider instance stay the same. Missing
ordinals and unverified launches between session files also split the
sequence. Retain a previously measured middle launch on replay. Check
`timeline.schema_version`.
New versions 4 and 5 both write `t3_run` observations. Readers of earlier
drafts must upgrade first. Released event files require no migration.
Older imported turns cannot reveal an omitted stage from their IDs
alone. Re-preview the authorized sources and append evidence to the
same targets. Keep the two original targets if a gap between them
closes within one native session. The preview now checks overlapping
Codex snapshots across targets before any append. When the resulting
interval has a hole, an earlier exact
task total can become an observed lower bound. Member and comparison
views propagate the same usage gaps. Rebuilding can clear a gap between
two imports if a measured launch on another task explains it. An
explicitly selected missing turn remains a gap. Neither operation
changes the recorded requests. New hosted Claude message
records use opaque IDs. Catalog 16 also reserves the corresponding
digest when indexing direct transcript imports.

The unreleased `codex_turn` format requires ordered `members`.
New non-reverted turns also carry `prefix` pairs of blinded position and
response evidence. Antigravity timeline receipts add optional `planner`
witnesses. Upgrade all readers together. Rebuilding cannot recover the
missing references in earlier development receipts. Recollect affected
trial imports from authorized sources in a fresh data root.
An Antigravity `planner_binding` ties a blinded response and, where
available, its ACP send to the native step. The binding supplies no
provider model. A separate `planner_origin` carries opaque references to
the native user-input interval and tool calls when available. T3 checks
message steps against these intervals during import. A fuller transcript
can disqualify a previous association by exposing a repeated response ID
or a user input separating two steps of the same launch. A rebuild cannot
recover omitted message steps or recheck the original selection.
To check an existing import, preview the authorized inputs again.
If a trial import merged disconnected
segments or lacks the original identities, reimport authorized sources
in a fresh trial root with a separate Run for each segment.

Validation and rebuild reject mixed hosted and unbound Desktop usage
on a single native thread with `ambiguous_usage_overlap`. A direct
ordinal does not distinguish an original response from its copy on a
reverted branch. This also applies to ordinary Desktop records written
by 0.11.0. Keep the source copies separate if they cannot be reconciled.

Ordinary Codex CLI snapshots, including records from 0.11.0 and earlier,
retain their raw readings. A missing resume marker or an explicit
`missing_initial_baseline: false` cannot establish a fresh process.
After rebuilding, an unproven first reading of 525 input and 175 output
contributes zero to both lower bounds. The total remains unknown.
The same rule applies to a cumulative cost when present. A separate
measured child cost can still establish a lower bound for the tree.
`report doctor` lists the affected Run under `completeness_gaps` with
`missing_initial_baseline`. An earlier compatible reading can restore
provable growth. The v1 link digest still uses the original projection
so existing links remain verifiable even when subtotals decrease.

New ordinary CLI readings may carry `counter_stream.desktop_thread`.
This public alias reserves the same thread on the direct Desktop path.
Each explicit association must agree in both directions. It does not
split the cumulative stream. An old CLI reading without
the alias remains readable. When a direct Desktop reading shares its
Run or task, reports withhold the unpaired CLI usage and cost and
show `ambiguous_usage_overlap`. This can reduce an observed lower
bound even for distinct threads whose disjointness is no longer
provable. Existing link digests still use the original measurements.
The live amounts in links, breakdowns and retries include this deduction
as well as verified corrections, supplements and disputed fields. A
valid binding alone cannot establish an exact current amount.

The public v3 outcome vocabulary adds `codex_turn` and a tool result
state of `nonterminal_poll`. Check `guarded_import.turn_evidence` for
turn selection and `guarded_import.code_mode` for script results.
Update readers of compact and JSON reports to distinguish a wait that
returned a live cell from a terminal result. A cache rebuild cannot
reinterpret a historical unknown without the source. An authorized
re-import can add observations to an existing native attempt. It cannot
replace its original request or charge it again.

The optional [Codex process meter](cli-design.md#verified-codex-process-metering)
also uses v3 `execution_evidence`. Upgrade all readers and validators
before enabling it. Existing direct imports and historical snapshots
retain their original semantics. New process facts require a dedicated
direct CLI Run. An unscoped historical record cannot prove the instance,
launch or continuity of a new meter. Overlap with an already reserved
anchor is rejected in either order. Do not backfill an old Run by
guessing those values. Earlier releases cannot reconstruct this projection.

## Harness formats are read at their named generations

An adapter reads the engine range that its source page names. It refuses anything
else with an explicit diagnostic instead of guessing: an older OpenCode store, for
example, fails as `unsupported_opencode_generation`. A source that ART no longer
writes fails as a retired source. When a harness changes its store or its exports,
a new adapter version supports the new generation. Harness versions older than the
supported range stay unsupported.

## Direct Codex tool evidence

The [native session reader](sources/codex_desktop_jsonl.md#pending-tools-and-the-last-line)
extends v3 `tool_call_completed` with the `pending` status, a scoped
`native_item_id` digest and `:tool:<stage>` result keys. A consumer that
counts each line as another attempt will overcount. Upgrade readers and
validators, update the data repository pin and run `art sync rebuild`
before publishing from new collectors. Check `sources[].direct_tools` for
`codex-desktop-tools-1` in the JSON capabilities of `openai/codex/desktop`.
The separate `codex exec --json` reader keeps its existing contract.
Guarded Codex locators can now include the optional digest described above.

Rust callers using `TelemetryDb::ingest_events` must supply the original
call before or in the same batch as any update. A T3 locator with a
Desktop digest also requires its native attempt in that batch or a
previous one. Rebuild development caches from layouts 43 through 52
before importing updates. Layout 52 retains the original direct
evidence, T3 call and attempt owners, verified rollback positions
and the scope and digest of each identified native attempt. An orphan,
a conflicting update or a second owner rejects the whole batch, even after
reopening the database. A tool without a native ID can be replayed
only with the same Run and original evidence. Changing the importer
alone is harmless. If a later snapshot turns that tool's position into
another call's result, direct import rejects the snapshot. Narrowing the
range to the earlier call does not bypass this check.

Two verified logs can reuse an ordinal for distinct calls. A direct
tool has no verified log identity. Its thread and ordinal must therefore
be free of T3 tools and verified rollback entries. If older imports
overlap, reconcile them with the original sources before rebuilding.
The upgrade never removes a published line or chooses one owner by
file order.

A metadata revision reserves the original response position even if
the first import contains only the revision. Writers reject conflicting
snapshots before appending. An existing conflict needs reconciliation
against the source before a rebuild can succeed. A running web search
with a terminal flag is rejected even without an item ID. This check
does not change the outcomes already recorded by older collectors.

Rebuild includes recorded historical calls in task outcomes. It preserves
their status and time, including intervals that older collectors measured
from text alone. New observations require a verified outcome for an end
time. An unresolved call also blocks complete closure of a still-open Run.
An unchanged older record can replay. If a new result would change a
published call that lacks the digest, ART refuses with
`unverified_desktop_tool`. A position alone cannot establish the match.
Rebuild cannot recover a call omitted by an earlier writer. Import the
authorized native log for the original Run and interval if still available.
Appending evidence never rewrites a previous Run-end declaration.

## Published records keep their meaning

The Run files of a data repository are append-only: a record is never rewritten,
and `art validate --base` refuses a change that would rewrite one. When a release
retires a format, its published records stay as they are. ART still reads a record
of a retired source as what it is, and marks the usage of its Run as missing.

What ART derives from these files can still improve, in two ways.

**A PR record can gain evidence.** A
[branch rebase chain](architecture.md#run-links-across-branch-rebases) links the
earlier commits of a Run to the final pull request. It is stored in the PR record
as `commit_rewrites`; the Run file stays byte for byte the same. PR records without
this field keep the direct and short-OID matching rules. Releases up to 0.10.0 miss
these links, and their validators reject the field. Upgrade readers and validators
before you publish such a record, and sync it only with a client that knows the
field. [Merged pull requests](cli-design.md#merged-pull-requests)
describes how a later sync retains or corrects a chain.

**Reports can refine coverage** without changing a stored reading. For example,
[Codex CLI counters](sources/codex_cli_jsonl.md#context-compaction) keep their
proven increments and v1 link bindings. Their Run totals reflect both
uncertain origins and possible missing remote compactions. A rebuild uses only the published
records, so it cannot recover a compaction marker or an unrecorded growth that only
the original Desktop rollout shows. New imports store such a gap with the Desktop
usage, as `missing_compaction_response`. Older readers can overlook it: use a
reader that knows it to judge whether totals and request counts are complete.
