# Changelog

Each `## <version>` section is reviewed with the version bump and becomes
the notes of that version's GitHub Release; the release workflow adds the
installation steps and the commit it published from. Releases before 0.3.3
are described on their GitHub Release pages.

## Unreleased

- **Usage of Claude project threads
  ([#172](https://github.com/illusion-tech/agent-run-tracker/issues/172)).**
  `art ingest claude-code-events` reads the events of a Claude Code cloud
  session, saved as `list_events` pages, for the harness
  `anthropic/claude-code/web`. Such a session leaves no transcript that ART could
  read. Each turn gives one usage record per model, with the estimated cost that
  Claude Code states, and one record per tool call. The turn that runs the import
  has no usage yet: import it in a later turn with `--run`.
  `art ingest inspect claude-code-events --turns` lists the turns of a Run, the
  bounds that select them and the page to read next. A turn belongs to the Run
  in which it began: `--previous-ended-ms` leaves out the turn in which an
  earlier Run of the session ended. Totals are never exact. The usage of a
  compaction or a subagent cannot be told from auxiliary calls to the same model,
  so it stays in the records as `unseparated_turn_usage` and no report counts
  it. The usage of subagents has not been measured. Sessions of an engine that
  does not list the messages of a turn, such as 2.1.288, give the usage of a turn
  without its tool calls. Previews and reports count these records as turns:
  `turn_usage_records` in JSON, `turns=` in the `Records` row of the Compact
  format. Earlier releases reject
  the new source, `claude_code_session_events`, so move the ART version that a
  data repository checks with before you publish such a Run. See
  [the source page](docs/sources/claude_code_session_events.md).
- **Run links after a PR branch rebase ([#177](https://github.com/illusion-tech/agent-run-tracker/issues/177)).**
  `art sync pr --rewrite` verifies a Run's earlier commit names against the
  final PR and reports link resolution separately from landed commits. On a
  rebuild, verified versions count once per Run. Resync retains verified
  chains for the same landing during temporary data conflicts and missing
  Run files. A shallow tip with a missing parent reports `rewrite_object_missing`
  and retains evidence for the same previously verified chain.
  Use `--drop-rewrite` to correct a chain filed on the wrong PR. Keep
  the original Run files.
  Upgrade validators before sharing PR files with the new optional
  `commit_rewrites` field. See [the sync guide](docs/cli-design.md#merged-pull-requests).
- **Codex compaction ([#150](https://github.com/illusion-tech/agent-run-tracker/issues/150)).**
  CLI 0.179.0 can omit a remote compaction from `turn.completed` without
  reporting it on stdout. Reports now flag every Run with CLI readings as
  `codex_compaction_unverified`, including previously published Runs. Their
  observed usage stays available, but complete totals and costs can become
  unknown. Existing v1 link bindings remain valid. Desktop already counted
  identified compaction responses once when response detail was complete.
  On import, a matched compaction between flat readings no longer hides later
  counter growth when another response record is missing. A selected marker
  whose nonblank ID has no matching response now leaves
  `missing_compaction_response`. Totals, cost and request count remain unknown
  even if the counter did not grow. Rebuilding older published Desktop records
  alone cannot recover omitted growth or markers. These changes never rewrite
  published data or require a schema migration.

- **Claude Code compactions computed before a Run**
  ([#178](https://github.com/illusion-tech/agent-run-tracker/issues/178)).
  Desktop computes a compaction ahead and can write its boundary much later. If
  it sent the call while no Run was active, the Run that holds the boundary kept
  its lower bound (`compaction_unmatched`) with no way to complete it. Importing
  the main transcript now finds the call in the session's compaction log and
  states it in the coverage proof (`earlier_compaction_calls`). The call only
  pairs the boundary: its request and usage stay outside the Run. A log that is
  missing, unreadable or does not show the call keeps the lower bound. So does an
  answered call that the range of a Run covers, until that Run imports it. A call
  without an answer stays the gap of the Run that covers it and holds no other
  Run back.

- **Publishing where only the REST API is available.** The portable Skill let the
  check of `art publish --via pr` stand in for the GraphQL query of the affected
  pull requests, but that check sees only pull requests in the data repository,
  not one from it into one of its forks. The Skill now asks for proof through the
  REST API that the data repository is not a fork and has no forks, before the
  approval and again right before each publication, and otherwise stops. Its `gh`
  commands always name the host, so `GH_HOST` cannot send them to another one. The
  behavior of `art` does not change.
- **Commands work again after a killed process** (#154). A process that was killed
  while it wrote left its lock file, and later commands that needed the lock failed
  until someone deleted the file by hand. This affected the active pointer, Run
  files, the user configuration, and PR and link records. The next command now
  takes such a lock over. It still refuses a lock that a process holds
  (`lock_held`), and one whose holder it cannot check (`lock_unverified`).
- **An interrupted start is reported** (#154). If `art run start` is killed after
  it wrote the Run and before the Run became active, the next `run start`, `run
  end`, `run defer` or `run clear-ended` in the worktree names the leftover Run.
  `art run start --json` adds it as `interrupted_start`. ART does not delete the
  record, and reports the Run also if the record cannot be read at that moment.
- **Claude Code compaction calls with several `user` records**
  ([#179](https://github.com/illusion-tech/agent-run-tracker/issues/179)).
  Claude Code can write more than one `user` record between the start of a
  compaction call and its answer. ART followed only one, so a single such call
  made the whole compaction log fail with `unpaired_model_call`, whatever the
  range. The main transcript was still imported, but its Run stayed a lower
  bound, and `art run finalize` could not complete a Run that had imported the
  log earlier. ART now follows any number of them. A missing, circular or
  ambiguous link still fails.

### Upgrading

- **Move the data repository first.** Releases up to 0.10.0 refuse a coverage
  proof with `earlier_compaction_calls`: `art validate` fails, and so does every
  report that loads the record. Before you publish a Run with such a proof, update
  `art-version.json`, or whatever sets the release your CI validates with, and
  every reader. All other proofs are unchanged.
- **Published records need no change.** A Run that kept `compaction_unmatched`
  because of a call before its start stays a lower bound until you import its
  main transcript again with this release and the original bounds, with the
  compaction log still in place.
- **Releases up to 0.10.0 and this one respect each other's locks.** They can be
  used in turn in one worktree and one data repository, except on records with
  the new proof field.
- **Import again where a compaction log failed** with `unpaired_model_call`. If
  the Run reports `compaction_unproven`, import the main transcript and the log
  into it with the same bounds as before. This only adds records, in the format
  of 0.10.0 unless a proof has the new field. If `art run finalize` refused the
  Run with `finalize_incomplete` for this reason, run it again.
- **Rust clients** that build a `CoverageProof::Main` need to set
  `earlier_compaction_calls`.
- ART rebuilds its derived SQLite cache from layout 28 to 29.
- **A lock file that 0.10.0 or an earlier release left still needs you.** ART
  cannot tell whether its holder has exited, and refuses it with
  `lock_unverified`. Confirm that no ART process is writing, and delete the file
  that the error names. The same applies between Windows and WSL, and between two
  data repository directories that lead to the same records through links.
- **0.10.0 does not take over a lock** that a killed process of this release left.
  Run a command of this release there first, or delete the file as before.
- **PR and link writes wait** up to 10 seconds for another such write in the same
  data repository. A second write to the same dataset used to fail at once. If
  the other write takes longer, `art sync links` now reports `lock_held` instead
  of `write_conflict`.
- **File systems without hard links.** A process killed at the moment it takes a
  lock can leave an empty lock file there, which ART refuses with
  `lock_unverified`.
- ART now also needs file locks in the directory of the user configuration, as it
  already did in the data repository and the Git directory.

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
