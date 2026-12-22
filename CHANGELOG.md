# Changelog

Each `## <version>` section is reviewed with the version bump and becomes
the notes of that version's GitHub Release; the release workflow adds the
installation steps and the commit it published from. Releases before 0.3.3
are described on their GitHub Release pages.

## Unreleased

- **OpenCode calls that cannot be published are refused.** A tool call without a
  call ID, or whose `data` is not JSON, used to be left out of
  `art ingest opencode` and its preview without an error or a count. Both now
  fail with `invalid_opencode_row` and exit code `2` before any write, and name
  the message and its `seq`. Calls that are still pending are counted in
  `pending_tools` as before, now including such calls, so importing a live
  session is not affected. **Impact:** a session that holds such a call no longer
  imports as a whole, also when an earlier release imported it. Bounds that leave
  its message out import the rest. Published records and `art validate` do not
  change. OpenCode writes every call as JSON with its ID, and no call of the
  measured store lacks either.
- **OpenCode calls that are still `streaming` are pending.** OpenCode creates a
  call with this status while its arguments arrive. `art ingest opencode` did not
  know it: it published such a call of a settled message at once, as `unknown`
  with the gap `unknown_tool_status`, and every later import of that message
  failed with `conflicting_record` once the call had ended. The call now counts in
  `pending_tools` until it ends, and `--finalize` publishes it with the gap
  `missing_tool_result`, as it does a `running` call. **Impact:** published
  records do not change and stay valid, and the adapter version stays
  `opencode-session-store-0.1`: it is part of what a repeated import compares, so
  a new one would make every published OpenCode record conflict. If an earlier
  release published a `streaming` call and the store still holds it as such, an
  import with `--finalize` now fails with `conflicting_record` before any write;
  bounds that leave its message out import the rest. No call of the measured store
  is `streaming`.
- **`art copilot watch` waits for the first finished request.** When tools of a
  session had finished and none of its `chat` spans had, the watcher tried to
  import and stopped with `copilot_no_final_chat`. It now waits for the next
  round, and it keeps the finished tools, also when the file is rotated, until it
  imports them with the first finished request. `art ingest copilot-otel` still
  refuses such a file, unless the Run already holds the session.
- **Copilot tools keep their request across rotated files.** When a file was
  rotated between a request and the tool it issued, `art copilot watch` could
  publish the tool without its request, or stop in every later round with
  `conflicting_record`. An import now also finds the request among the records
  of the Run, so a tool can be imported after the file of its request is gone,
  and without another request beside it. A tool waits while its request has not
  finished or may be in an archive that cannot be read. A tool names a span of
  its own trace, so two traces of a session may use one span ID; such a file was
  refused with `copilot_duplicate_span_id`. **Impact:** a tool whose two
  `model_call` attributes name different requests is refused with
  `copilot_tool_request_conflict` also when only the records of the Run show it.
  Published records do not change: a tool that was published without its request
  stays so, and no longer stops the import when the request turns up later.
- **`art copilot watch` finds the end of an invocation in any later file.** While
  the archive with an unfinished request could not be read, the watcher kept only
  the current file. When that file was rotated in turn, the root span in it was
  forgotten, and the request stayed pending without a message after its archive
  was back. The watcher now keeps every later file with a span that had started
  before the archive was replaced, or that states no start. Files with newer
  spans only are dropped once they are rotated and can be read. Files that cannot
  be read used to add an entry each for good. Of those without a known needed
  span, a session now waits for the eight most recent, and the new warning
  `pending_recovery_given_up` reports each older one that it gives up. The
  private state of an earlier version is read as it is. A request that an earlier
  version left pending like this can still be added: join its archive and the
  files that follow it into one file, in order, and import that into the same Run
  with `art ingest copilot-otel`.
- **`art copilot watch` reads the end of a rotated file.** Lines that Copilot
  added to a file after its last round were lost without a message when the file
  was rotated before the next one, unless the file had unfinished requests. This
  was most likely with `--hook` and `--once`, and for a session that had its
  first round only after the rotation. The next round of each session now also
  reads the archives of the files since its last round, up to the eight that were
  replaced last. If such an archive cannot be read, the watcher waits for it,
  within the limit of eight above. Half a line at the end of a rotated file no
  longer stops the watcher. A file that was created and replaced between two
  rounds is still not found. **Impact:** a file that is deleted instead of moved
  now causes the warning `pending_recovery_unavailable`, which a watcher gives
  when it begins to wait instead of in every round. Published records do not
  change. Requests that an earlier version lost can still be added: import the
  archive into the same Run with `art ingest copilot-otel`.
- **`art copilot watch` follows a renamed file that still grows.** A Copilot
  process keeps the file it opened: after a rename it goes on writing to the
  renamed file, and only the next process creates a new one. The watcher read
  such a file once after the rename at most, so later requests in it were lost,
  without a message once the session went on in the new file. Each round now
  reads a rotated file again when it has become longer, among the eight that
  were replaced last, also when only half a line at its end was completed.
  Without `--hook`, it does so for every session that had a round for the Run
  before, not only for the one that the current file names, and prints one
  result for each. A session that waits for such a file goes on when that is
  back or was corrected. While no file had the watched name, every round failed,
  and a watcher without `--once` stopped with exit code `1`. It now reads the
  renamed file and waits for the new one. **Impact:** once a round has read the
  file, a missing file and one that names no session yet are no errors any more,
  so a round that used to fail with `copilot_missing_chat` succeeds.
  `copilot_hook_session_mismatch` and `copilot_hook_no_calls` no longer occur
  for a session that a round has accepted. Published records do not change.
  Requests that an earlier version lost can be added as described above.
- **`art copilot watch` checks which rotated file it reads.** It used to read the
  first file by name whose first line matched, so a copy from before the rotation
  could hide the rest of the archive. It now reads the longest file if the others
  are beginnings of it. If they differ, or all are shorter than what was read,
  the new warning `rotated_file_ambiguous` asks to leave only the whole file, and
  the watcher waits. An archive that an import would refuse, for example for its
  content, no longer stops every round: the new warning `rotated_file_refused`
  gives the reason, the other files are imported, and a tool whose request may be
  in that archive waits until it is corrected.
- **Copilot sessions keyed by response ID take no more imports.** A session that
  is registered with `otel_response_id_v1` is refused with
  `copilot_retired_key_scheme` before any write. Its records stay readable and
  valid. **Impact:** none for sessions that 0.9.1 registered, which use
  `otel_trace_span_v1`. Only earlier development builds wrote the old scheme. To
  go on after one of them, use a new Copilot session and a new Run.
- **Pull requests through the REST API** (#159). `art publish --via pr` no
  longer needs GraphQL or the `gh pr` commands built on it, so it works in
  sessions that may call only GitHub's REST API. Before the push it reads
  `gh api repos/<owner>/<repo>` instead of `gh auth status`, which could
  call a token that REST accepts invalid: a repository that GitHub reports
  under another name stops the publication until the remote names its
  current address, and so does, for a push or for auto-merge, a login
  that GitHub says cannot push. A retry that pushes nothing needs no push
  access. Pull requests are found with `GET /repos/<owner>/<repo>/pulls`
  and opened with `POST`, whose answer gives the number and address
  directly. Every page is read, and only a pull request whose head is the
  branch of the repository itself counts: one from a branch of the same
  name in a fork, which `gh pr list --head` took for the branch's own, is
  never reused. The pull request reused or opened must show the commit
  just pushed; one that still shows another head after about seven
  seconds fails with exit code `1` after the push, without auto-merge.
  Only auto-merge and the merge queue still need GraphQL, the only API
  GitHub offers them through: `--auto-merge` makes a GraphQL request
  before the push and, where it fails, exits `1` with nothing pushed.
  Where GraphQL cannot be read, `auto_merge` is read through REST and
  `pull_request.in_merge_queue` is `null`, no longer `false`, with the
  reason in the new `pull_request.merge_queue_unknown`.
- **Checks before a publication updates a branch** (#159). A push to a
  branch that already exists used to give its new records to any open pull
  request from it, which merged them on its own when auto-merge was on.
  Now `--via pr` first lists every open pull request from the branch in
  the data repository, into any base: one with auto-merge on or in the
  merge queue stops the publication with exit code `1` and nothing pushed,
  unless it is the pull request into the baseline branch and
  `--auto-merge` is given, and so does one whose merge queue cannot be
  read. An existing branch of a data repository that GitHub reports as a
  fork is not updated, since its pull requests can be in other
  repositories. Before anything is fetched, every fetch and push URL of
  the remote must be HTTPS at the default port or SSH, since `gh` reads
  the API only at the default HTTPS endpoint of the host, and every push
  URL must name the repository of the fetch URL. Error messages no longer
  show a remote URL with its user part, query or fragment. For the
  library, `Forge` gains `check_auto_merge` and `list_open_from`, which
  gives each pull request with its base, `Forge::check` takes whether
  push access is needed, `Forge::find_open` takes the commit pushed,
  `PullRequest` gains `head_sha`, and `MergeState::in_merge_queue` is an
  `Option<bool>` with the reason in `merge_queue_unknown`. Publishers
  that keep to the pinned release of a data repository still need GraphQL
  until the pin moves to a release with this change.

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
