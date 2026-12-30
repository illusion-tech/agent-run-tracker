# Changelog

Each `## <version>` section is reviewed with the version bump and becomes
the notes of that version's GitHub Release; the release workflow adds the
installation steps and the commit it published from. Releases before 0.3.3
are described on their GitHub Release pages.

## Unreleased

### Highlights

- **Identify competing Codex imports** (#234). When two Runs compete to
  register the primary source for a process, the rejected import now
  reports `conflicting_host_claim` even if the other Run commits during
  the ownership checks. Check the owning Run before trying again.

- **Resume an interrupted collection** (#206). Use `--checkpoint FIRST LAST`
  with reviewed Codex Desktop and T3 timeline imports. `art run checkpoints`
  shows the confirmed ranges, missing tail and interrupted batches in the
  local data repository. [Recheck the sources](docs/cli-design.md#resume-a-checkpointed-collection)
  before ending a Run as complete. A T3 owner that already ended can
  replay its recorded launches to unblock the remaining Runs. Later
  batches can supply authorized diagnostic logs. Separately reviewed
  child imports leave the root's progress unchanged. If older T3 headers
  expire, ART keeps verified results and pending tools. You can preview
  a window after the entire interrupted batch. ART lists any unwritten
  segments for later collection and blocks a complete end until they
  are accounted for. If the Run write fails after ART saves the intent,
  the diagnostic reports `partial` and `verify_target`. Check the Run and
  `art run checkpoints` before previewing the batch again.

- **Release a Run without inventing a task** (#207). Preview and confirm
  `run shelve` or `run abandon`, verify private receipts with `run drafts`
  and use `run resume` when a real task exists. Drafts retain their
  evidence and claim ownership outside reports and publication.
  Linked T3 children remain reportable while their parent is a draft.
  SQLite rebuilds preserve draft claims. Incremental imports reject
  batches that replay a draft or reuse its native requests in another Run.
  If confirmation stops mid-write, JSON diagnostics identify the saved
  steps and which target to verify before retrying.

- **Check where to record before starting** (#203). Run
  `art --json --data-repo "$data" --repo "$repo" preflight --task "$task" --harness "$harness" --runtime "$runtime"`
  to check the destination, local release pin, readers and current Run offline.
  A conflicting worktree pointer stops the check before ART opens records.
  Check the decision and verify ownership before continuing a saved Run.

- **Query the CLI and handle partial failures** (#204). Run
  `art --json describe run end` or name another command to inspect its
  arguments, mode-specific results and side effects offline. JSON failures include a
  stable code, retry guidance and known steps, including a push whose
  remote outcome still needs verification. A repeated `run finalize` cleanup
  failure identifies the existing end so callers can avoid a second write.
  Descriptions flag possible Git object downloads by `sync pr`,
  `validate --base`, `run start`, `run link-commit --oid` and `report doctor`.
  In partial clones, `publish --dry-run` now leaves missing objects untouched.
  It reports an unreadable pin as `pin_unavailable` and stops if it cannot
  compare baseline records.
- **See why rebased links remain unresolved** (#219). `report doctor`
  shows the candidate PR, endpoints and whole-chain verdict for each
  linked earlier version, including intermediate commits. A failed chain
  leaves the links separate and the landing counts unchanged.

- **Confirm what you reviewed** (#202). Preview an ordinary import with its
  destination and pass `--expect-selection` to reject changed evidence before
  appending. Every changed publication now checks its reviewed files,
  baseline, destination and merge options before pushing.

- **Open a new projection cache faster** (#222). ART creates the layout in
  one transaction. Repeated reports on the same connection reuse query
  plans and read fresh evidence, including proofs added by other Runs.
- **Read selected task fields as JSON** (#209). Use
  `art --json report task "$task" --fields total_runs,total_tokens,metric_coverage.total_tokens`
  to check Run count, token bounds and gaps. Page through Run rows,
  warnings or member assignments with
  [`--limit` and `--offset`](docs/cli-design.md#select-task-fields).
- **Plan T3 collection before registering Runs** (#205). Send minimal
  host pages to `art ingest t3 --pages --plan` with named native files.
  Check the segments and gaps, then use the same input to preview a
  single Codex turn or a task across engines. ART rejects conflicting
  page snapshots and duplicate native planner claims before registration.
  The portable Skill includes
  a [runnable example](skills/agent-run-tracker/references/ingestion.md#review-the-plan-and-preview).
- **Check a collection workflow offline** (#208). Use
  [`ingest capabilities --workflow`](docs/cli-design.md#check-a-workflow-offline)
  to check child histories, delegations, engine switches, compaction,
  incremental replay and deferred closure. Add `--native-version` to
  check the engine version against each route. Codex CLI replay distinguishes
  direct imports from verified process metering. T3 Codex queries explain
  when a missing compaction response blocks a launch. Direct Claude
  transcript queries explain how to exclude copied history. MiniMax Code
  queries distinguish replay in the same Run from verifying a separate
  Run's own range. A deferred closure requires a linked work item.
  Copilot OTel queries explain how compactions count as ordinary chat requests.
- **Protect a Run from a previous executor's retries** (#200). Supply the
  original `--expect-run <RUN_ID>` to `run end`, `run defer`, `run link-task`,
  `run link-commit` and direct imports that can use the current Run.
  ART checks ownership under lock. A matching end clears the pointer.
- **Import Codex children with inherited history in T3** (#197).
  Supply the complete numbered file and a verified native delegation.
  ART checks the parent and child headers and counts only the child's
  selected requests and tools. Conflicting native readings of a copied
  parent response block the import in either order. A missing compaction
  response leaves a gap until the child response is imported.
- **Import T3 threads with escaped IDs** (#198). T3 encodes the thread
  inside a launch ID. ART compared the raw text, so threads of delegated
  tasks failed with `unverified_t3_item`. The single-turn and timeline
  imports now check the exact ID that T3 builds, for all three engines.
- **Keep delegated Claude Code work apart from its parent** (#198). A
  delegated thread is imported on its own Run with its parent, its actual
  engine and the delegation evidence. Its requests never count as work of
  the parent thread.
- **Count Claude Code compactions in T3 imports** (#198). Supply the
  session's compaction log to count each call that a launch encloses.
  `missing_compactions` shows the ones that remain unattributed.
- **Check a Run before you end it** (#201). `art run readiness` says,
  without writing, whether the Run can end, whether its evidence supports
  `complete`, which metrics are exact, lower bounds or unknown, and what
  you still have to confirm. It tells measured zero usage from a Run that
  was never measured and from a child that an ancestor's summary covers.
- **Refuse an end that hides a known gap** (#201). `art run end
  --require-ready` applies the same check under the lock of the Run. The
  receipt now shows the declaration as saved, whether it was reused, and
  the current coverage.
- **Find unmeasured Runs** (#201). `art report runs <TASK_ID>
  --unmeasured` lists them even if they declared `complete`.

### Upgrading

- Keep a checkpointed collection on a supporting CLI and the original
  local data repository. Older versions cannot enforce the private
  checkpoint. Existing records and uncheckpointed workflows need no
  migration.

- Before using drafts, upgrade readers and writers sharing the checkout.
  Preserve [private receipts and pending records](docs/compatibility.md)
  across cache rebuilds. No public data migration is needed.
- Allow additional diagnostic fields and read JSON warnings on separate
  stderr lines before the final error. Preserve stdout check results even
  on failure. See the [CLI migration notes](docs/compatibility.md#cli-diagnostics-and-command-descriptions).
  The diagnostic changes leave historical data and validation unchanged.
- Specify `--minify` only once per report. Scripts that passed it both
  before and after `report` now receive `argument_conflict` and exit code 2.
  Use the command description's `scope` to place inherited options. Check
  `retry` when a specific source, Run or publication code replaces a generic
  failure (#204).
- **Platform support** (#225). ART officially supports Linux and Windows.
  Routine CI no longer runs the CLI language tests on macOS. You can still
  try building from source on macOS, without a compatibility guarantee.
  The set of prebuilt binaries is unchanged.
- Run `art sync rebuild` for SQLite layout 56. The new
  [rewrite diagnostics](docs/cli-design.md#diagnose-a-rewrite-chain) use
  existing PR and Run records. Accept the optional `rewrite_candidates`
  array in doctor JSON and update Rust `UnresolvedCommit` literals.
- Check `timeline.pages.schema_version = 1` before using `--pages`.
  Existing v4 and v5 evidence still works. Planning requires no data
  migration or cache rebuild.
- **Publishing scripts must change.** Review a fresh `publish --dry-run`
  and pass the top-level `selection` as `--expect-scope` for every change.
  Direct pushes must go to the same repository as the fetch URL. PR retries
  now validate the full candidate even without a push and stop if the branch
  tree differs (`unit_branch_tree_mismatch`). See
  [compatibility](docs/compatibility.md) for Rust callers. Ordinary imports
  retain their one-step mode. These checks need no data migration.

- The `--expect-run` guard is optional. Existing calls and stored data keep their
  behavior. Update scripts that retry after a timeout to
  [reuse the saved ID and verify the original record](docs/cli-design.md#guard-a-write-to-the-active-run).
  Explicit `--run` continues to leave the pointer in place.
- Treat missing workflow rows in older builds as undeclared. A matching
  reader alone cannot establish that the workflow is available.
- Upgrade readers and validators before sharing new records. ART 0.12.1
  cannot read the new `codex_child_history` observation. Older records
  remain readable without migration. Check for
  `guarded_import.native_child_history`, then preview the original log
  again using the [child's inclusive boundary](docs/sources/codex_desktop_jsonl.md#inherited-native-child-history).
- In Rust, `TelemetryDb::ingest_events` now rejects a changed request
  under an existing ID when the request belongs to an inherited child
  or is a parent response the child copied. The entire batch rolls back.
  Replaying the same evidence from a different producer remains valid.
- Preview rejected threads again with the T3 identifiers unchanged.
  Existing references and replays of ordinary threads stay the same.
- Single-turn and timeline imports reject `thread:delegated-task:` threads
  as independent roots for every engine. Use a verified launch for Codex
  or Antigravity delegates. For Claude Code, supply timeline `delegation`
  and a Run started with `--parent`. Publish the registered T3 parent
  first or include it with the child.
- Upgrade the validator of the data repository before you publish
  delegated Claude Code Runs or hosted compactions. ART 0.12.1 and
  earlier reject these records. Writers rebuild the local claim catalog
  at version 22 to prevent a direct import from duplicating a hosted
  compaction or vice versa.
- Rebuilding reports and adding events to a local cache now reject a
  Claude Code compaction claimed by two Runs, even when one copy came
  through T3. Validate combined datasets before rebuilding and resolve
  conflicting claims before publication. Valid data needs no migration.
- `art run end` still declares `complete` by default, even for a Run
  without usage. Add `--require-ready` to new automation. Record formats
  and validation are unchanged by this check.
- The JSON receipts of `art run end` and `art run clear-ended` gain
  `declaration` and `coverage`, and the rows of `art report runs` gain
  `measurement`. Rust callers must supply `RunFilter::unmeasured`.

## 0.12.1

### Highlights

- **Collect later Codex turns after a T3 disconnect** (#194). An older
  turn with no end event could block collection for the rest of the
  session. Both the single-turn and timeline imports can now select a
  later turn when a separate, verified turn has closed in between.
  ART counts only the selected turn's requests. The interrupted turn
  stays unresolved.

### Upgrading

- If ART 0.12.0 reported `unverified_codex_turn`, preview the original
  authorized log again. Check the selected range before importing with
  the new selection. If the preceding turn is still open or the
  interrupted turn resumes, keep the gap.
- No data migration is needed. Upgrading or rebuilding reports leaves
  existing records and end declarations unchanged.

## 0.12.0

### Highlights

- **Follow one task across T3 Code Desktop sessions** (#188). Use
  [`art ingest t3`](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.0/docs/cli-design.md#collect-a-t3-task-across-engines)
  to preview a task timeline against authorized Codex, Claude Code and
  Antigravity logs. Keep one Run per continuous stretch of the same engine,
  provider instance and native session. Switching back starts another Run
  on the same task. A model change alone can stay in the same Run.
  Your agent can collect in batches without a background service. Check
  the preview before writing. Each Run commits separately, so you can
  replay an interrupted import without counting the same launch twice.
- **Collect work while a turn is still running** (#188). On Codex 0.180.0,
  a matching T3 activity item lets you collect through a completed item
  and pick up the rest later. Interrupted turns keep their observed usage.
  ART can recognize a terminal Claude Code message at the end of a log
  and match Antigravity responses using a full transcript and ACP server
  log. Rejected evidence now identifies the failed check.
- **Check what a request actually used** (#188). Preview an independent
  request inventory or an OpenAI response receipt with `art ingest evidence`.
  You can fill gaps without adding a second request. Reports distinguish
  configured, sampled and provider-reported models, including a verified
  Gemini response for an Antigravity step. For Codex CLI 0.179.0,
  [verified process metering](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.0/docs/cli-design.md#verified-codex-process-metering)
  reconciles the process counter with native requests and remote compactions.
- **See which tool calls still need a result** (#185, #188). Codex Desktop
  records attempts when they start. A call awaiting output is pending. Text
  alone leaves the outcome unknown. A Code Mode poll can return while a script
  is still running. Reimport the initiating range into its original Run to
  attach a late result, even after closure, without counting the attempt twice.
- **Read coverage for each metric** (#186). A Run can have an exact token
  count even when a tool outcome is unknown. Task, Run, breakdown,
  comparison and doctor reports distinguish exact values, lower bounds,
  unknowns and inapplicable metrics. Failed requests still count towards
  effort. Success rates use confirmed outcomes. Reports distinguish request
  retries, tool retries and work redone in a new Run.
- **Trace work from execution to independent review** (#188). Compare
  effort with `report breakdown --by runtime` or `--by agent`. Use
  `report task TASK_ID --members` to check assignments, then preview
  corrections with `art ingest evidence`. You can also
  [follow deliveries, adoption and review](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.0/docs/cli-design.md#work-results-and-handoffs).
  Shared work counts once across a selection. Compare provider-based
  estimates separately from hypothetical costs.
- **Hand off a worktree or register missed work** (#187). Once the previous
  executor releases control, preview and confirm `art run handoff`. You can
  resume an interrupted transfer while the old log finishes writing.
  `art run backfill` registers a verified historical interval without moving
  the active Run or rewriting Git history. Import usage separately from
  the registered session and range. Reports separate registration time,
  observed requests, tool activity, work and delivery.
- **Two new model IDs.** The December 29 registry adds
  `inclusionai/ling-3.3-flash` and `tencent/hy4.1-flash`. The latter has a
  [Tencent Cloud list price](https://www.tencentcloud.com/document/product/1300/78937)
  from December 24, 2026. The older `tencent/hy4-flash` keeps its own ID.
  Ling has no verified first-party USD rate in this release.

### Upgrading

- **Upgrade together.** Finish pending handoffs with the same build and
  evidence. Upgrade readers, validators and the data repository's
  `art-version.json` pin before writers share new records. ART 0.11.0
  cannot validate T3 Runs or read all new v3 events. Run `art sync rebuild`
  for SQLite layout 55. Writers refresh the claim catalog to version 21.
  Published Run files and v1 link digests stay intact. Review all affected
  files with `art publish --dry-run` before confirming `--expect-scope`.
- **Expect different historical totals.** Without an independent inventory,
  37 logged requests can now appear as 37 observed with an unknown total.
  Check `request_coverage` and `metric_coverage` in JSON. Legacy direct
  record counts keep their meaning. Missing launches, compaction responses
  or usage can turn task and member totals into lower bounds or unknowns.
  Linked subtotals reflect corrections and disputes. Older Runs may show
  unassigned work or unknown agents. Missing tool time no longer appears
  as a measured zero in task text. A missing Antigravity result no longer
  counts as a confirmed cancellation. Earlier status defaults can appear
  as unknown. Bound T3 requests require provider evidence for pricing.
- **Check Codex counters and overlapping sources.** A first CLI reading of
  700 with no proven baseline now contributes zero to the observed lower
  bound. The total remains unknown. A preceding reading of 400 in the same
  continuous stream can establish 300 of growth. Cumulative costs can fall
  too. If older CLI and Desktop records could overlap, ART can withhold
  the CLI contribution. Two readings of 400 can change from 800 observed
  to 400 with `ambiguous_usage_overlap`. The original readings remain available.
- **Recheck tool and timing gaps.** For unresolved Codex tools, wait or
  end with `--completeness partial --gap-reason unresolved_tool_results`.
  Use `pending_tool_result` for confirmed transcript ranges with only
  pending tools. A late result can clear a gap tied to that attempt.
  Earlier unscoped declarations remain. Rebuilding counts historical
  Desktop attempts and preserves old text-only timings. New imports count
  tool duration only with a verified end. Codex meter requests without
  timestamps now count on first import and rebuild, with no inferred
  duration. Check older backfills against the original session. Rebuilding
  cannot detect a past selection from the wrong session on its own.
- **Check source conflicts before combining records.** Validation and
  rebuild reject conflicting owners, response identities and revisions.
  Re-preview the original authorized files to recover missing calls or
  identities. Do not combine moved copies of tools without stable IDs.
  For early T3 trials, check `timeline.schema_version = 5`. Recollect trials
  with missing turn identities or merged session boundaries in a fresh data
  root. A rebuild cannot recreate missing evidence.
- **Recheck comparisons and integrations.** Corrected assignments, repair
  participation and tool results at the cutoff can change acceptance or
  exclude a sample. A verdict at or after the reviewer's first repair counts
  as a self-check. Keep the original comparison inputs. Rust callers
  must update struct literals and exhaustive matches. Pass the original call
  and source bindings to `TelemetryDb::ingest_events` in the same or an earlier
  committed batch. An orphan or conflicting update rejects the batch.
  See the [compatibility guide](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.0/docs/compatibility.md)
  for the API changes and recovery steps.

## 0.11.0

### Highlights

- **Usage of Claude project threads** (#172). A Claude Code session in the cloud,
  such as the thread of a Claude project, leaves no transcript on a disk, so its
  Runs had no usage. `art ingest claude-code-events` now reads the events that the
  platform keeps of the session, for the harness `anthropic/claude-code/web`. Each
  turn gives one usage record per model, with the cost that Claude Code estimates,
  and one record per tool call. `art ingest inspect claude-code-events --turns`
  lists the turns of a Run and the page of events to read next. The
  [Skill](https://github.com/illusion-tech/agent-run-tracker/blob/v0.11.0/skills/agent-run-tracker/references/sources/claude_code_session_events.md)
  has the steps, and the
  [source page](https://github.com/illusion-tech/agent-run-tracker/blob/v0.11.0/docs/sources/claude_code_session_events.md)
  the exact rules.
- **Commit links survive a rebase of the PR branch** (#177). If a Run linked its
  commits before the branch was rebased, `art sync pr --rewrite` now connects them
  to the final commits of the pull request. ART replays each step with Git and
  accepts only what it can prove. The result is stored with the pull request; the
  Run file does not change. The output counts these links in `run_links`, apart
  from the commits of the pull request. See
  [Merged pull requests](https://github.com/illusion-tech/agent-run-tracker/blob/v0.11.0/docs/cli-design.md#merged-pull-requests).
- **More Claude Code Runs with a compaction can be complete** (#178, #179).
  - Claude Code Desktop can compute a compaction long before it uses it. If it did
    so before the Run started, the Run stayed a lower bound (`compaction_unmatched`)
    for good. ART now finds the call in the compaction log and leaves its usage out
    of the Run.
  - A compaction call with several `user` records made the import of the whole
    compaction log fail with `unpaired_model_call`. ART now reads such logs.
- **Honest totals for Codex Runs with a compaction** (#150).
  - Codex CLI can leave a remote compaction out of its usage without saying so. Runs
    with CLI usage are now marked `codex_compaction_unverified`, and their totals
    are lower bounds.
  - For Codex Desktop, a compaction no longer hides later usage when a response is
    missing from the log. If the response of the compaction itself is missing, the
    Run is marked `missing_compaction_response`.
- **Commands work again after a killed process** (#154). A process that was killed
  while it wrote left a lock file that blocked later commands until someone deleted
  it. The next command now takes such a lock over. If `art run start` was killed
  before its Run became active, the next command that takes the lock of the active Run,
  such as `art run start` or `art run end`, names the one that was left behind
  (`interrupted_start`).
- **Safer publishing without GraphQL.** The Skill now asks for proof that the data
  repository has no forks before it relies on the check of `art publish` alone. That
  check cannot see a pull request into a fork. `art` itself does not change.
- **Registry and prices.**
  - Cursor is now called Grok Build. The IDs `anysphere/cursor/ide` and
    `anysphere/cursor/cli` stay valid. `anysphere/cursor/ide` is the editor, and
    `art registry lookup --harness "Grok Build"` lists it beside
    `xai/grok-build/cli`. The new Agents Window and Grok Build on the web are other
    surfaces, which are not registered yet.
  - `art registry lookup --harness "GitHub Copilot"` now also lists
    `github/copilot/cli`.
  - The [models.dev](https://models.dev/models.json?type=all) snapshot of 2026-12-23
    adds `subquadratic/subq-savant-1.5`, for a total of 749 models.
  - The prices of all 26 models were compared with the pages of their vendors on
    2026-12-23. None has changed.

### Upgrading

- **Move the data repository first.** Releases up to 0.10.0 reject the records
  below: `art validate` fails, and reports can fail or miss them. Before you publish
  one, update `art-version.json`, or whatever sets the release that your CI validates
  with, and every reader.
  - A Run with usage from `art ingest claude-code-events`.
  - A Claude Code Run whose coverage proof has `earlier_compaction_calls`.
  - A pull request record with `commit_rewrites`.
- **Published records need no change.** ART rebuilds the derived SQLite cache and its
  local index on first use.
- **Reports on Codex CLI Runs change**, also for Runs that are already published. The
  observed usage stays, but the total and the cost can become unknown. Existing links
  stay valid.
- **Import again to complete older Runs.** Use the original bounds. This only adds
  records.
  - For `compaction_unmatched`, import the main transcript, with the compaction log
    still in place.
  - For a log that failed with `unpaired_model_call`, import the main transcript and
    the log. If `art run finalize` refused the Run with `finalize_incomplete` for this
    reason, run it again.
  - For Codex Desktop, import the original log. A rebuild from published records cannot
    recover usage or markers that they do not hold.
- **Keep the old commits when you rebase a PR branch.** `art sync pr --rewrite` needs
  them and their parents in the local repository.
- **Lock files.** 0.10.0 and 0.11.0 respect each other's locks and can take turns in
  one worktree and one data repository, except on the new records above. ART still
  refuses a lock that a process holds (`lock_held`), and one whose holder it cannot
  check (`lock_unverified`), such as a lock file that 0.10.0 left behind.
- **Scripts.** JSON reports and previews have the new field `turn_usage_records`, and
  the `Records` row of the Compact format has `turns=`. `art sync pr --json` adds
  `run_links`, and `art run start --json` adds `interrupted_start` after an
  interrupted start. `art report doctor` can now state an `unresolved_reason` for a
  commit whose pull request was synced without it.
- **Rust clients** that build a `CoverageProof::Main` or a `PrSyncRecord` need to set
  the new fields `earlier_compaction_calls` and `commit_rewrites`.
- Use `art` and `agent-run-registry` 0.11.0 together, and install the [matching
  Skill](https://github.com/illusion-tech/agent-run-tracker/tree/v0.11.0/skills/agent-run-tracker)
  with its entire `references/` directory.

### Known limits

- The usage of a Claude project thread is always a lower bound.
  - A turn has no usage until it has ended, so the turn that runs the import has to be
    imported in a later turn, with `--run`.
  - The usage of a compaction or a subagent cannot be told from other calls to the same
    model. It stays in the record as `unseparated_turn_usage`, and no report counts it.
    No thread with a subagent has been measured.
  - Older engines, such as 2.1.288, do not list the messages of a turn. Their turns are
    recorded without tool calls.
- A remote compaction that Codex CLI left out cannot be recovered from its output.

## 0.10.0

### Highlights

- **Publish without GraphQL** (#159). `art publish --via pr` now finds, opens
  and reads pull requests through GitHub's REST API, so it also works in cloud
  sessions and other environments that close GraphQL. Only `--auto-merge` and
  the state of the merge queue still need GraphQL, because GitHub offers them
  nowhere else.
- **No unexpected merges when a branch is updated** (#159). A push to an
  existing branch adds the new records to every open pull request from it.
  `art publish --via pr` now looks at all of them first, and pushes nothing if
  one could merge the records on its own because auto-merge is on or it is in
  the merge queue. It also checks that every address of the remote names the
  same repository, and never takes a pull request from a fork for its own.
- **Copilot files that are rotated** (#163, #166, #167, #168).
  `art copilot watch` could lose requests, or stop, when the file of Copilot was
  renamed or replaced. It now reads the lines that were added after its last
  round, also while a running Copilot process still writes to the renamed file,
  and finds the request of a tool and the end of an invocation in any of the
  files. If it cannot read a rotated file, or cannot tell which copy is whole,
  it warns, imports the rest and waits for that file. It also waits for the
  first finished request of a session instead of stopping with
  `copilot_no_final_chat`.
- **OpenCode tool calls are complete or refused** (#163, #165). An import used
  to leave out a tool call without an ID, or with data that is not JSON, and did
  not say so. It now stops with `invalid_opencode_row` and names the OpenCode
  message that holds the call. A call whose arguments are still arriving
  (`streaming`) now counts in `pending_tools`. Once its message had settled, it
  used to be published as `unknown`, and every import after the call had ended
  failed.
- **Prices and models**. The public reference pricelist `2026-12-22` adds Claude
  Opus 5.6 and Claude Sonnet 5.6 and now covers 26 models. No price of the other
  models has changed. The [models.dev](https://models.dev/models.json?type=all)
  snapshot of 2026-12-22 adds nine model IDs, bringing the total to 748. Reports
  now also recognize the names that GitHub Copilot uses for Claude models, such
  as `claude-opus-5.6` for `anthropic/claude-opus-5-6`. A name alone gives no
  cost estimate: that also needs a price of the model and the usage of the
  request. The pricelist has no price for Claude Opus 4.8, Sonnet 4.6 and Haiku
  4.5. All existing IDs and aliases remain available.

  - `alibaba/qwen-audio-3.1-understanding`
  - `anthropic/claude-opus-5-6`
  - `anthropic/claude-sonnet-5-6`
  - `baidu/ernie-5.5-flash-preview`
  - `baidu/ernie-light-dt-1.0`
  - `baidu/unlimited-svg`
  - `kwaipilot/kat-coder-v2.5-dev`
  - `moonshotai/kimi-k3.2-flash`
  - `prism-ml/ternary-bonsai-2.5-27b`

### Upgrading

- **Published records need no change**, and the layout of the derived SQLite
  cache stays the same. Reports on Copilot Runs now give Claude models their
  registered IDs, and can show a cost estimate that was missing before where the
  model has a price. ART 0.9.1 can read and validate records that 0.10.0 writes,
  but it does not know the new model IDs, aliases and prices. Publishers that
  install the release that the data repository pins in `art-version.json` get
  these changes once the pin moves to 0.10.0.
- **No prebuilt binary for macOS.** Releases now attach `art` only for Linux and
  Windows. On a Mac, install it from source with
  `cargo install agent-run-tracker --version 0.10.0 --locked`. The macOS binary
  of 0.9.1 stays available. If you need one of a later release, open an
  [issue](https://github.com/illusion-tech/agent-run-tracker/issues).
- **`art publish --via pr` refuses more**, with exit code `1` and nothing
  pushed.
  [Publication](https://github.com/illusion-tech/agent-run-tracker/blob/v0.10.0/docs/cli-design.md#publication-art-publish)
  has the complete rules.
  - It does not update a branch with an open pull request that has auto-merge on
    or is in the merge queue, unless you give `--auto-merge` and it is the pull
    request into the baseline branch. If the merge queue cannot be read, it does
    not update a branch that has an open pull request.
  - It does not update an existing branch of a data repository that is a fork.
  - Every URL of the remote must use SSH, or HTTPS at the default port. Every
    push URL must name the repository of the fetch URL, and GitHub must still
    know the repository under that name.
  - `--auto-merge` stops before the push where GraphQL is not available.
- **Scripts that read the JSON of `art publish`** must expect `null` in
  `pull_request.in_merge_queue` when the merge queue could not be read. It used
  to be `false`. `pull_request.merge_queue_unknown` gives the reason.
- **Move every `art copilot watch` of a file to 0.10.0 together.** Both releases
  keep the private state of the watcher in the same file, and a round of 0.9.1
  drops what 0.10.0 added to it. Requests that Copilot then adds to a rotated
  file can be lost without a warning.
  - First stop the watchers of 0.9.1 that are still running. Then upgrade the
    `art` that your hooks, scheduled tasks and manual `--once` calls run. An
    installed hook runs the `art` on the `PATH` and does not have to be
    installed again.
  - Only then run a round with 0.10.0. It takes over the state that 0.9.1 left.
    Do not run 0.9.1 on that file again.
  - If both releases have already taken turns, import the rotated files into the
    same Run with `art ingest copilot-otel`.
- **Keep rotated Copilot files** beside the current file until the Copilot
  processes that wrote them have ended and the watcher has had a round after
  that. A file that was deleted instead of moved now causes the warning
  `pending_recovery_unavailable`. New warnings are `pending_recovery_given_up`,
  `rotated_file_ambiguous` and `rotated_file_refused`; the
  [Skill](https://github.com/illusion-tech/agent-run-tracker/blob/v0.10.0/skills/agent-run-tracker/references/sources/copilot_otel.md)
  says what to do about each.
- **Requests that the watcher of 0.9.1 lost** can still be added. Import the
  rotated file into the same Run with `art ingest copilot-otel`. If a request
  stays pending, join the file and those that followed it into one, in order,
  and import that. A tool that was published without its request stays so.
- **`art copilot watch` reports differently.** Without `--hook`, a round can
  import several sessions of the Run and prints one result for each. Once a
  round has read the file, a missing file is no longer an error.
- **Two more cases fail an import** with exit code `2`. A Copilot tool whose two
  `model_call` attributes name different requests is refused with
  `copilot_tool_request_conflict` also when only the records of the Run show it.
  A Copilot session that is registered with the retired key scheme
  `otel_response_id_v1` is refused with `copilot_retired_key_scheme`; go on with
  a new session and a new Run. Only some development builds before 0.9.1 used
  that scheme. Sessions with `otel_trace_span_v1` are not affected, whichever
  build registered them.
- **OpenCode sessions that imported before can now fail.** That is the case if a
  session holds a call without an ID or with invalid data, or if `--finalize`
  meets a `streaming` call that an earlier release published
  (`conflicting_record`). Bounds that leave its message out import the rest. ART
  has met neither case in a real session.
- **Rust clients** that implement `publish::Forge` need to add
  `check_auto_merge` and `list_open_from` and adapt `check` and `find_open`.
  `PullRequest` has a new field `head_sha`, and `MergeState::in_merge_queue` is
  an `Option<bool>`. The types in `copilot::watch` have changed as well.
- Use `art` and `agent-run-registry` 0.10.0 together, and install the [matching
  Skill](https://github.com/illusion-tech/agent-run-tracker/tree/v0.10.0/skills/agent-run-tracker)
  with its entire `references/` directory.

### Known limits

- `art copilot watch` does not find a file that Copilot created and that was
  replaced between two rounds. Import such a file with
  `art ingest copilot-otel`.
- As in 0.9.1, the totals of a Codex Run that compacted its context may leave
  out the compaction calls (#150), and a command that is killed can leave a lock
  file behind (#154).

## 0.9.1

Version 0.9.0 was not completed: only its `agent-run-registry` crate reached
crates.io, and there is no `art` 0.9.0. Everything below is new since 0.8.0.

### Highlights

- **GitHub Copilot** (#94, #95, #153). ART reads the local OpenTelemetry
  file that Copilot CLI and the Copilot App write.
  `art ingest copilot-otel --file <FILE> --run <RUN>` imports the requests
  and tool calls of one session. The App appends every session to one file,
  so select one with `--session <ID>`.
  `art copilot watch` follows a growing file, and
  `art copilot install-hooks` writes a hook that collects once when a
  session ends. `art ingest copilot-session` checks the journal of a session
  against what the OTel import recorded and writes nothing. Every command
  takes an explicit `--run`: ART never infers the Run. The readers are
  verified with CLI 1.0.125 and App runtime 1.0.126-4. Copilot cloud tasks
  are not supported.
- **Exact totals for Claude Code transcripts** (#145). Until now, every Run
  imported from a transcript was a lower bound, because a transcript does
  not show whether requests are missing. Each import now also writes a
  coverage proof: counts and digests of the requests, subagents, compactions
  and engine versions it saw, never usage, prompts or native IDs. When a
  Run ended as `complete` and its proofs pass every check, its totals are
  exact. Otherwise `art report doctor` names the failed checks in
  `coverage_checks`. The measured entry points are `sdk-cli` from 2.1.352,
  and Claude Code Desktop and the interactive CLI from 2.1.353. A Run's usage
  covers the calls that do the agent's work: the main loop, subagents and
  compactions. It leaves out auxiliary calls such as session titles, prompt
  suggestions and permission checks.
- **End a Run after its session stops** (#135). A Run that imports its own
  session ends while its last request is still in flight. `art run defer`
  now records what is needed to close the Run and frees the worktree. Once
  the session has stopped writing, `art run finalize --run <RUN_ID>` imports
  the rest and ends the Run, as `complete` if nothing is missing.
  `art run deferred` lists the Runs that still wait. This works for Runs that
  hold only Claude Code transcript imports.
- **Lower bounds apart from gaps** (#134). `art report doctor` lists Runs
  whose totals are only lower bounds in `lower_bound_runs`, and keeps
  `completeness_gaps` for Runs that miss records. A Run that ends while only
  its last request is pending can say so with
  `--completeness partial --gap-reason uncollected_tail`, which ART checks
  against the recorded imports.
- **Prebuilt binaries** (#139). Each GitHub Release attaches `art` for Linux
  on `x86_64` and `aarch64` (glibc 2.35 or later), macOS on Apple silicon and
  Windows on `x86_64`, with SHA-256 digests and GitHub build provenance
  attestations. `cargo binstall agent-run-tracker` installs them, and builds
  from source on other systems, such as Intel Macs.
- **Build origin and pinned release** (#137, #138). `art --version` shows the
  commit and date of the build, or that Cargo built it from crates.io.
  `art report doctor`, `art run start` and `art publish` compare the build
  with the release that the data repository pins in `art-version.json` and
  report a mismatch in `art_pin`. They warn and never refuse to run.
- **Full commit IDs in links** (#155). `art run link-commit --oid` resolves an
  abbreviated commit ID to the full one, so the link matches the commits that
  `art sync pr` records. Where ART cannot confirm the repository, such as in
  another clone or after the Run has ended, it accepts only a full ID.
  Abbreviations recorded by earlier releases resolve through the PR records
  when exactly one commit fits.
- **More prices**. The public reference pricelist `2026-12-21` covers 24
  models instead of four. It adds Claude Fable 5.1, Sonnet 5.5 and Haiku 5.5,
  the GPT-6 family, Gemini Carbon, Helium and Hydrogen, MiniMax M4 Highspeed
  and M3.1 Flash, and four GLM-5.3 and GLM-5.4 models. Prices of the models
  already listed have not changed. Where a vendor charges more for long
  prompts, the estimate uses the base rate, and the entry says so (#130).
- **Model and harness registries**. The
  [models.dev](https://models.dev/models.json?type=all) snapshot of 2026-12-21
  adds 23 model IDs, bringing the total to 739. The harness registry adds
  `github/copilot/cli`. All existing IDs and aliases remain available.

  - `abacusai/smaug-flash`
  - `affine/affine-i-9b`
  - `allenai/molmo3-4b`
  - `anthropic/claude-mythos-5-2`
  - `ath-maas/ovisocr3`
  - `bytedance-seed/coze-2.2-turbo`
  - `bytedance-seed/seed-character-251128`
  - `google/gemini-helium`
  - `literal-labs/whittle-9b`
  - `meituan/longcat-2.6-flash-preview`
  - `meta/muse-glimmer-1.5`
  - `mistral/mistral-5-flash`
  - `mistral/mistral-5-nano`
  - `paddlepaddle/paddleocr-vl-1.6`
  - `prime-intellect/intellect-4`
  - `sensenova/sensenova-6.9-flash`
  - `stepfun/stepaudio-3-chat`
  - `substrate-ai/orion-plus-27.1`
  - `tether/visionpsy2-850m`
  - `typesafe/jev-1.16.0`
  - `xiaofengalg/mechvl-4b-rl`
  - `xiaomi/mimo-v2.6-pro-mopd`
  - `xiaomi/xiaomi-ocr-0`

### Upgrading

- **Move the data repository first.** Validators of earlier releases reject
  the coverage proofs that every Claude Code transcript import now writes
  (`transcript_coverage`) and the Copilot records. Before you publish a Run
  collected with 0.9.1, update `art-version.json`, or whatever sets the
  release your CI validates with.
- **Existing records need no change.** ART rebuilds its derived SQLite cache
  from layout 24 to 28. A Claude Code Run imported by an earlier release stays
  a lower bound until you import its files again with 0.9.1 and the original
  bounds.
- **Reports can differ for the same records.** Requests of newly priced
  models now have a cost estimate, and Runs move from `completeness_gaps` to
  `lower_bound_runs`. Scripts that read every partial Run need both arrays.
  `art report doctor --compact` adds `lower_bound=<N>` and `open=<N>`, and
  `open_runs` lists Runs without an end that started more than a day ago.
- **Some commands refuse what they used to accept**, with exit code `2`:
  - `art run end` refuses to end a Run while its imports hold pending records
    (`pending_units_at_end`), unless it ends as `partial` with
    `missing_response_records` or, when only the last request is pending,
    `uncollected_tail`.
  - `art run link-commit --oid` refuses an ID that names no commit or several
    (`unknown_commit`, `ambiguous_oid`), that is not hexadecimal
    (`invalid_oid`), or that is abbreviated where ART cannot confirm the
    repository (`abbreviated_oid_outside_repository`,
    `abbreviated_oid_unconfirmed_repository`).
  - Claude Code imports and previews refuse `--since-ms` after `--until-ms`
    (`inverted_range`).
- **`art --version` prints more than the version**, for example
  `art 0.9.1 (crates.io)`. Match the prefix `art 0.9.1`, or read
  `art --json version`.
- **Rust clients** that match `EventPayload` exhaustively need to handle the
  new Copilot and `TranscriptCoverage` variants.
- Use `art` and `agent-run-registry` 0.9.1 together, and install the
  [matching Skill](https://github.com/illusion-tech/agent-run-tracker/tree/v0.9.1/skills/agent-run-tracker)
  with its entire `references/` directory.

### Known limits

- Whether the cumulative counters of Codex include compaction calls is not
  verified, so the totals of a Codex Run that compacted its context may leave
  those calls out (#150).
- A command that is killed can leave a lock file behind, which you then have to
  remove by hand once no `art` process is running (#154).

## 0.8.0

### Highlights

- **Bundled public reference pricelist and read-only report cost recomputation** (#123, #128). `agent-run-registry` now embeds a schema-validated public reference pricelist (`USD` per 1M tokens, dated `effective_date` timelines, `checked_at` dates, strict HTTPS URL validation, and duplicate-key rejection), inspectable offline via `art registry pricelist [--model <MODEL>] [--date <YYYY-MM-DD>]`.
  - `art report task`, `runs`, `breakdown`, `compare`, and `doctor` recompute reference costs read-only from `usage::Bounds` (`Partition` vs `Subsets`) using `started_at_ms -> ended_at_ms -> recorded_at_ms` without mutating Run JSONL files or v1 Task link bindings.
  - Native request costs keep priority, distinct `cost_basis` buckets stay strictly isolated (`sdk_estimated`, `pricelist_recomputed`, `billed_actual`, legacy/unversioned `unknown`, and `mixed` with explicit `null` top-level amounts), `Distribution` exposes `attributed_cost` and `unattributed_cost`, `report compare` decouples USD evidence and cost coverage warnings from `token_basis_mismatch` and detects per-model `pricelist_entry_mismatch`, and reports surface `pricing_gaps` and `registry_version` diagnostics.
- **Bilingual CLI help, Pretty reports, and diagnostics**. Select English or Simplified Chinese with `--lang` or `ART_LANG`. Both catalogs ship in the binary. `--lang auto` follows system preferences. Compact and JSON output, including existing diagnostic strings, stay language independent.
- **Claude Code context compaction ingestion** (#119). Import Claude Code compaction calls from `subagents/model-calls/calls.jsonl.record` separately with `art ingest claude-code`. Reimport the same range to pick up pending calls after their responses arrive.
- **OpenCode compaction accounting** (#125, #126). Document what an OpenCode compaction message proves and what it cannot: a compaction is an operation of zero to several model calls, so it produces no request record and its usage is not included in reported observed totals—full Run totals remain unknown and reported observed values are lower bounds only. The source's measured baseline moves to OpenCode 2.6.4, and records retain the adapter version that wrote them.
- **Deterministic rebase commit replay recovery** (#117). `art sync pr` verifies a differing patch-id at the same position by replaying the original commit onto the landed parent with `git merge-tree --write-tree --merge-base`, backfills `main_oid` when trees match, keeps private Git errors local, and counts runtime replay failures in `replay.unavailable`.
- **Usage, coverage, and Git directory fixes**.
  - Count distinct Claude Code subagent and child Run requests once each in observed tokens and estimated cost (#112).
  - Count a shared Codex counter increment once when a work item includes every possible owner (#113).
  - Recover exact output and total tokens for a resumed Codex counter when the first reading and its proven reasoning count agree (#114).
  - Report zero reasoning tokens when output is known to be zero, including a Run's share of a cumulative counter (#115).
  - On Unix, `art run start` and `art run status` find the correct active Run when the Git metadata directory has a non-UTF-8 name (#22).

### Upgrading

- Derived SQLite cache rebuilds automatically from layout 23 to 24. For read-only reporting and cache rebuilds, existing Run JSONL files and v1 Task link bindings need no edits or backfill; historical v3 records carrying `cost_usd` with missing `cost_basis` or unversioned `pricelist_recomputed` remain readable under `cost_basis = "unknown"`.
- **Validation and publish gate for unpaired historical cost records**: `0.8.0` tightens write-time and `art validate` checks so `cost_usd` and `cost_basis` must appear together, whereas `0.7.0` accepted `cost_usd` with `cost_basis: null`. Because `art publish` runs `art validate` across the entire target data repository, any existing unpaired historical record will fail validation and block publishing even unrelated new Runs. Run `0.8.0`'s `art validate` against existing data repositories before switching CI or publishers, and do not guess a `cost_basis` for historical amounts just to pass validation.
- Before sharing the first Claude Code compaction records, upgrade the data repository's readers and validator. Older validators reject the new `compact_req` and `compact_attempt` identities. To add compactions to an ended Run, use `--run` and the original session bounds (#119).
- Use `art` and `agent-run-registry` 0.8.0 together, and install the [matching Skill](https://github.com/illusion-tech/agent-run-tracker/tree/v0.8.0/skills/agent-run-tracker) with its entire `references/` directory.

## 0.7.0

### Highlights

- **Reports for people and agents** (#86). `art report` commands now use
  Pretty by default. Choose `--compact` for rows of named fields. Use
  `--json` for the complete query result or `--json --minify` for the same
  result on one line. Try the synthetic example in
  [English](https://github.com/illusion-tech/agent-run-tracker/blob/v0.7.0/README.md#try-the-sample)
  or [简体中文](https://github.com/illusion-tech/agent-run-tracker/blob/v0.7.0/README.zh-CN.md#运行示例)
  (#91).
- **Run details on demand** (#97, #98). Use `art report runs <TASK>` with
  `--run <RUN_ID>`, `--incomplete` or `--failed-or-cancelled` to inspect
  token usage, model records, timing and coverage. The report separates
  direct usage from tree records and preserves unknowns and lower bounds.
- **Work item breakdown** (#99). `art report breakdown <TASK>` shows token
  use by role, harness, model or outcome, recorded wall time and observed
  PR rework rounds. With comparable clocks, `--same-clock` also shows how
  much time parallel Runs covered together.
- **Work item comparisons** (#100). `art report compare --cohort <FILE>`
  combines a local cohort and independent acceptance evidence with Run
  usage. Compare tokens per accepted item, delivery times and first
  decisions. Shared work counts once in the whole cohort.
- **Repair and retry evidence** (#103). Record verified scopes offline
  with `art sync links` and check their status with `art report links`.
  The breakdown shows repair, retry, intersection and union separately.
  Requests in both categories count once in the union. A PR round or a
  failed Run alone leaves the corresponding costs unknown.
- **Read-only desktop session lookup** (#84). `art ingest locate` checks
  the native session ID in an authorized MiniMax Code, Codex Desktop or
  Claude Code Desktop directory. `ingest capabilities` lists support per
  source. Use `--local` privately with `ingest inspect --located-stdin`
  to check uniqueness, file identity and the completed prefix again.
  Imports still require an explicit file.
- **Model registry**. The [models.dev](https://models.dev/models.json?type=all)
  snapshot adds seven IDs, bringing the total to 716. All existing IDs
  and aliases remain available.

  - `bytedance-seed/seed-2.2-turbo`
  - `cloudflare/clef-2`
  - `deepseek/deepseek-v4.1-flash-1214`
  - `magicpath/juice-1`
  - `microsoft/mai-thinking-1`
  - `minimax/MiniMax-M4-Highspeed`
  - `sakana/fugu-max-v2`

### Upgrading

- Scripts that parse text should switch to `--json`. Pretty and Compact
  can show a selection of Runs and warnings. JSON preserves every result
  of the requested query. Consumers of `ingest capabilities` should allow
  the new `sources[].locate` field.
- Existing Run and PR records need no edits or backfill. ART rebuilds
  its derived SQLite projection from layout 22 to 23. Keep the source
  files available and use a dedicated ART cache.
- Upgrade data repository readers, validators and publishers before
  sharing the first optional `tasks/<bucket>/links-<number>.json` file.
  Review `art publish --task <TASK> --dry-run` before sharing. Publishing
  a single Run excludes task links. Rust clients matching
  `publish::FileKind` exhaustively need to handle `FileKind::Links`.
- Use `art` and `agent-run-registry` 0.7.0 together. Projects that check
  model IDs must upgrade their registry dependency to recognize the new
  IDs. The harness registry is unchanged. Install the
  [matching Skill](https://github.com/illusion-tech/agent-run-tracker/tree/v0.7.0/skills/agent-run-tracker)
  with its entire `references/` directory.

## 0.6.0

### Highlights

- **Offline identity and source discovery** (#80, #81, #83). Use
  `art registry lookup` for harness and model candidates, with adapter
  names per entry point. Verify the actual identities and pass exact IDs
  to `art registry check`. Use `art ingest capabilities --harness <ID>`
  for supported formats, inputs and ranges. These commands read no
  private logs and require no Run or data repository.
- **Read-only selection preview** (#82, #83). `art ingest inspect`
  reports observed model counts, engine version evidence and actual
  source boundaries in `identity` and `range`. The Skill shows how to
  verify an authorized selection before recording.
- **OpenCode session store** (#78, source review in #79). `art ingest
  opencode` and `art ingest inspect opencode` read the sessions, messages
  and parts of the session store that OpenCode keeps on the local machine
  (`<data-dir>/opencode.db`), opened read-only in one read transaction,
  for sessions written by OpenCode 2.0.0 or later. They publish one
  request per assistant message and one tool call per call, keyed by the
  upstream ID alone, and read the two part layouts of the store, the rows
  of `session_part` and the inline `content[]` of older sessions. Only the
  output side of the usage is published: `tokens.output` is the visible
  output and `tokens.reasoning` sits beside it, so the total output is
  their sum; the stored input counts may be context-sized rather than
  metered and stay unknown (`input_usage_unproven`), and `cost` may be an
  actual charge and is never published. A request ends when the provider
  response body ended (`time.streamed`), before the step settled its
  tools. The history a fork copied holds new message IDs and is not
  published. A message publishes once it settles, a call once it ends, and
  both under `--finalize`. `--from-seq` and `--to-seq` select whole
  messages by `seq`. A Run with OpenCode requests has the coverage gap
  `transcript_unrecorded_calls`.

### Upgrading

- Existing Run files and derived caches need no migration. Before sharing
  the first OpenCode records, upgrade the data repository's validator and
  readers to 0.6.0 so they recognize `opencode_session_store`. Existing
  records retain their meaning under the forward upgrade policy (#85).
- Use `art` and `agent-run-registry` 0.6.0 together. The registered IDs
  and aliases are unchanged from 0.5.2. For the matching Skill, use
  [the versioned instructions](https://github.com/illusion-tech/agent-run-tracker/tree/v0.6.0/skills/agent-run-tracker)
  and keep the entire `references/` directory with them.
- Consumers of `art --json ingest inspect` should allow the new
  `identity` and `range` fields. Rust clients matching `RecordKey`
  exhaustively need to handle `RecordKey::Opencode`. Check struct
  literals and exhaustive patterns for the new `preview` field on
  `claude_transcript::Parsed`, `claude_otlp::Parsed`, `zcode::Parsed`
  and `codex::Diagnostics`.

## 0.5.2

### Highlights

- **Unanswered Claude Code attempts** (#57). An attempt that got no
  response no longer counts as pending once its session has sent the next
  request, also when that request differs from the attempt or starts a new
  chain. Until now only a resend of the same request completed it, so a Run
  could end with `missing_response_records` although no request was in
  progress. The attempt is published as `incomplete`, the same record that
  `--finalize` gives. The last attempt of a session, and an attempt that a
  forked session copied from its parent, still wait.
- **Model registry**. Refreshed from models.dev. Five IDs are new:
  `openai/gpt-6.3-astra`, `openai/gpt-6.3-astra-healthcare`,
  `openai/gpt-6.1-terra-healthcare`, `openai/gpt-6-luna-healthcare` and
  `thinkingmachines/inkling-2-mini-base`. No ID was removed, and the
  harness registry is unchanged.

### Upgrading

- 0.5.2 reads and writes the same data as 0.5.1, so a data repository and
  its writers can move to it one at a time, without converting any Run. A
  Run that ended with `missing_response_records` keeps that gap.

## 0.5.1

### Highlights

- **Publishing records** (#61). `art publish --task <TASK_ID>` or
  `--run <RUN_ID>` sends the records of a work item, or of a Run, to the
  remote of the data repository: every Run that links the work item,
  shared Runs included, with its PR and task records. It fetches the
  baseline branch (`origin` and its default branch unless `--remote` and
  `--base-branch` say otherwise) and works in a temporary worktree, so the
  branch, index and files of the data repository stay as they are. Files
  equal to the baseline are not published again; a Run that has not ended
  or links no work item, or a change that rewrites a published record, is
  refused before anything is pushed, after the same validation and
  baseline check as `art validate --base`. `--via push` pushes to the
  baseline branch; `--via pr` pushes the branch of the unit
  (`art/<dataset>/task-<number>` or `art/<dataset>/<run_id>`) and opens or
  reuses its pull request, and `--auto-merge` turns on auto-merge for the
  pushed commit, with `--merge-method` where no merge queue decides.
  The remote heads are fixed before any file is read, so a publication
  that lands in between makes the older one fail instead of being
  replaced, and records that the branch of the unit holds and the data
  repository lacks stop the publication (`unit_branch_ahead`). A section
  linked to an archive publishes at the path Git tracks. The report gives
  the auto-merge and merge queue state that the forge reports, and an
  error after the push keeps the branch, commit and pull request it knows.
  `--dry-run` lists the files and their differences without any Git write.
  `git` and `gh` use the login the user already has, every `gh` call names
  the host of the remote, and ART reads no token.

### Upgrading

- 0.5.1 reads and writes the same data as 0.5.0, so a data repository
  and its writers can move to it one at a time, without converting any
  Run. `art publish` needs `git`, and `gh` logged in to the host of the
  remote for `--via pr`.

## 0.5.0

### Highlights

- **ZCode session store** (#48). `art ingest zcode` and
  `art ingest inspect zcode` read the usage tables of the session store
  that ZCode keeps on the local machine (`<data-dir>/db/db.sqlite`),
  opened read-only in one read transaction, for sessions written by
  engine 0.16.9 or later. They publish one request per attempt of a
  logical request and one tool call per call, keyed by the upstream ID
  alone: a record belongs to one Run in the whole data repository. A
  turn is published once the engine has ended it, and an open turn
  under `--finalize`. A tool call states the time the tool itself ran.
  Preview and import compare each turn with the engine's own total and
  report `open_turns`, `pending_tools`, `unplaced_tools`,
  `unreconciled_turns` and `question_wait_ms`. `--since-ms` and
  `--until-ms` select whole turns by the time of the prompt that began
  each. A Run with ZCode requests has the coverage gap
  `transcript_unrecorded_calls`.
- **Harness and model registries** (#55). ART now holds the registries of
  canonical harness IDs (`<publisher>/<product>/<surface>`) and model IDs
  (`<lab>/<model>`), in the new crate `agent-run-registry` that other
  projects depend on to check the same IDs; the harness registry comes from
  LaneFlow. `docs/registry.md` states the registration rules: a declared ID
  must be registered exactly, and a case variant, display name, alias or
  hint is only a candidate. An ID is usable from the release that includes
  it.
- `minimax/minimax-code/desktop` is registered, and the models.dev snapshot
  is refreshed, which adds `minimax/MiniMax-M4` among others.
- `art report doctor` lists the models that requests name but the model
  registry does not hold (`unregistered_models`), to register.
- **Checking a data repository against a Git baseline** (#59).
  `art validate --base <REV>` also compares the data repository with the
  commit that `<REV>` names: every Run file under `data/v1` that the commit
  holds must still be at its path and begin with the records it held, and
  every PR or task record it holds must still be at its path
  (`run_record_rewritten`, `run_file_removed`, `record_file_removed`, exit
  code `2`). Line ends are compared as records are read, so the LF that the
  writer appends after a CRLF checkout is no rewrite. Data repository CI can
  pass the base of a pull request, so that a change that is otherwise
  consistent cannot rewrite or remove a published record. A revision that
  names no commit, or a data root outside a Git working tree, is a runtime
  error; without `--base`, validation is unchanged.
- **Work items of a Run** (#60). Event schema v3 links a Run to its work
  items, written `gh:<owner>/<repo>#<number>`, in `task_linked` records
  instead of `run_started`. A Run links one or several work items: repeat
  `--task` on `art run start` or `art run restore`, or add one later with
  the new `art run link-task`. Links are only added, a repeated link
  changes nothing, an ended Run takes no new one, and `art run end`
  refuses a Run without one (`run_without_work_item`). `art run status`,
  `art run list` and `art report task` show the work items of each Run; a
  Run of several work items counts whole under each of them
  (`shared_runs`) and once in `art report summary`.
- **Dataset declaration.** A data repository declares in
  `data/v1/datasets.json` the repository whose work items each dataset
  records. Every writer, `art sync pr`, `art sync task` and `art validate`
  refuse a malformed work item (`invalid_work_item`) and one of another
  repository (`work_item_elsewhere`). A dataset without a declaration
  takes no record, with or without a work item (`dataset_undeclared`).
  `art validate --base` treats a change to the declaration as no appended
  data (`datasets_changed`).
- **The adapter guide is split by source** (#65). Each source has a page of
  its own under `docs/sources/`, named after its source ID, and
  `docs/adapters.md` is the index of the sources and of the rules that hold
  for every source. The text moved without a change; a reference to a
  numbered section of the old guide, such as section 1.2, now leads to a
  page.
- **The Skill has a page per source** (#65). `references/ingestion.md`
  keeps the steps that every import shares and the end of the run, and
  leads to `references/sources/<source_id>.md`, which states where the
  file of the source is, how a Run is selected in it and its commands.
  `SKILL.md` and the two reference files keep their names.

### Upgrading

- `art run start` and `art run restore` refuse a harness ID that the
  registry does not hold exactly, and `art validate` fails a Run whose
  `run_started` names one (`unregistered_harness`). Register a missing
  harness in ART before a Run names it.
- `art validate` of 0.4.0 and earlier rejects the records of the source
  `zcode_session_store` as unknown (`invalid_identity`), so a data
  repository that holds them needs a validator of this version or later,
  in its CI too.
- Event schema v3: ART reads and writes `schema_version = 3` only, and
  reports v2 records as `unsupported_schema_version`. Convert published v2
  data once as `docs/architecture.md` section 6.7 describes: every record
  takes version 3, `run_started` loses `session_id` and `task_id`, and a
  former `task_id` becomes one `task_linked` record. ART ships no
  converter. Add `data/v1/datasets.json` to the data repository at the same
  time: ART writes nothing to a dataset that it does not declare, so a
  new data repository needs it before its first Run.
- 0.4.0 and 0.5.0 share no Run file: 0.4.0 writes and validates v2 only,
  0.5.0 v3 only. Move the validator in a data repository's CI, its
  published data and every writer to 0.5.0 together. A Run that 0.4.0
  started stays v2: end it with 0.4.0, or convert its file before 0.5.0
  appends to it and link a work item with `art run link-task` if it has
  none.
- `art run start` and `art run restore` no longer take `--session`: the
  harness session of a Run's records is their source anchor. `run restore`
  requires at least one `--task`. The worktree pointer no longer stores a
  session or task, and the `--json` output of `run start` names
  `task_ids` instead of `session_id` and `task_id`.
- The SQLite cache layout changes (`runs` no longer holds a task, the new
  `run_tasks` holds the links); an existing cache is rebuilt on first use.

## 0.4.0

### Highlights

- **Claude Code OTel log events** (#30). `art ingest claude-code-otel` and
  `art ingest inspect claude-code-otel` read the log events that Claude Code
  exports through OpenTelemetry, from a file of OTLP/JSON lines that a local
  receiver writes; an import never listens on a port. The source names
  requests the session transcript does not record, such as compactions and
  Desktop prompt suggestions, together with their estimated cost: in a
  measured `-p` session and a measured Desktop session, the imported totals
  equal the engine's own `cost-state` in every token field and in cost. The
  interactive terminal CLI is not measured and not supported yet. Telemetry
  is set before the session starts, the engine version comes from
  `app.version` and must be 2.1.335 or later, and the account attributes on
  every event are never read. A session goes through one source: its OTel
  logs share the anchor of its transcript, and the writer and `art validate`
  reject records of a second source for that anchor
  (`anchor_source_conflict`). Nothing in a file proves that every exported
  event arrived, so a Run with OTel requests carries the coverage gap
  `otel_delivery_unconfirmed` and reports its totals as lower bounds; gaps in
  `event.sequence` only appear in the diagnostics. A tool follows the
  request it names and waits, also under `--finalize`, while that request is
  absent from the file.
- **MiniMax Code session logs** (#44). `art ingest mcode` and
  `art ingest inspect mcode` read the append-only `messages.jsonl` a
  MiniMax Code conversation writes and publish its requests, tool calls
  and PTC child calls. Records are keyed by the upstream ID that survives a
  rewrite of the history — a request by its `responseId`, a tool by its
  `toolCallId`, a child call by its own ID — so a log rebuilt by compaction
  or inherited by a fork keeps every identity, and a record belongs to one
  Run only: an overlapping or whole-log re-import is refused.
  `--since-ms` and `--until-ms` select the requests created in a range,
  together with the tools they announced, which lets one conversation be
  split across Runs. Input tokens are the sum of the uncached input and both
  cache categories, and a reply that was interrupted or failed keeps its whole
  metering as an observed lower bound, never as an exact value; `error` records
  as `failed` and `aborted` as `aborted`. The log states neither a reply-completion time nor
  when a tool call was issued, so request end, latency and tool durations
  stay null; effort, reasoning tokens and cost stay null too, so a Run
  reports observed usage instead of an exact total.

### Upgrading

- `art validate` before 0.4.0 rejects the records of the sources
  `claude_code_otlp` and `minimax_code_session_jsonl` as unknown, so a data
  repository that holds them needs a validator of 0.4.0 or later, in its CI
  too.

## 0.3.3

### Highlights

- **Dependencies updated past their advisories** (#46). The 0.3.2
  lockfile, which `cargo install --locked` builds, held `serde_json`
  1.0.154 (RUSTSEC-2026-0649, -0650, -0659) and, through `rusqlite` 0.32,
  SQLite 3.46.0 (RUSTSEC-2026-0459). `serde_json` moves to 1.0.157 and
  `rusqlite` to 0.43, which bundles SQLite 3.54.1. CI now checks the
  lockfile for advisories.
- **Released by a workflow** (#47). Once a version bump reaches `main` and
  a maintainer approves the `release` environment, GitHub Actions publishes
  the crate through crates.io trusted publishing, tags the commit and
  creates the GitHub Release from `CHANGELOG.md`, after the advisories and the
  tests pass. No maintainer token is involved.
