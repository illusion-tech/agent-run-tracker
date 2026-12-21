# Changelog

Each `## <version>` section is reviewed with the version bump and becomes
the notes of that version's GitHub Release; the release workflow adds the
installation steps and the commit it published from. Releases before 0.3.3
are described on their GitHub Release pages.

## Unreleased

- **Full commit OIDs in links** (#155). `art run link-commit --oid` used to
  record the OID as given, so a link made with an abbreviation never
  matched the full OIDs that `art sync pr` maps, and `art report doctor`
  listed it as unresolved for good. In a worktree of the repository where
  the Run is active, the one whose active pointer names it or, with
  `--run`, a linked worktree that shares its Git directory, `--oid` is now
  resolved with `git rev-parse --verify <OID>^{commit}` in either object
  format, and the full OID of the commit is recorded. A name that no commit of the
  repository has (`unknown_commit`) or an abbreviation of several
  (`ambiguous_oid`) is refused with exit code `2`; a full OID is checked
  the same way. Anywhere else only a full SHA-1 (40) or SHA-256 (64)
  hexadecimal OID is accepted, in lowercase: an abbreviation is refused
  outside a Git repository or where `git` cannot run
  (`abbreviated_oid_outside_repository`) and in any other repository
  (`abbreviated_oid_unconfirmed_repository`): another clone or a fork of
  the repository, which shares its history, a Run that has ended, even
  where `run end --run` kept its pointer, one active nowhere, or a data
  repository other than the one the pointer names, which may hold no
  record of the Run, and
  wherever `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_OBJECT_DIRECTORY` or
  `GIT_ALTERNATE_OBJECT_DIRECTORIES` points Git at objects that the Git
  directories holding the pointers do not show. Anything other than 4 to 64
  hexadecimal digits fails with `invalid_oid`. A refused `--oid` writes
  nothing; the default, `HEAD`, is unchanged.
- **Recorded abbreviations resolve through PR evidence** (#155). Links
  that an earlier release recorded with an abbreviated OID are not
  rewritten. When the cache loads the repository, such a link resolves to
  the one commit of all PR records that starts with it, when that commit
  has a full OID, its `Agent-Run:` trailer names the link's Run or the
  link names its PR, it belongs to the PR the link names if any, and the
  abbreviation has at least 7 hexadecimal digits. In the cache the link
  then takes the full OID, so a Run that linked a commit short and again
  in full counts it once. Doctor lists any other abbreviated link with
  the reason `abbreviated_oid: no single PR commit attributed to this Run
  or to the linked PR starts with it`, where it used to give none. A PR
  mapping matches links only by a full OID: one that holds an
  abbreviation no longer resolves a link that holds the same string, and
  instead of matching nothing, a full OID that an earlier release recorded
  in upper case now matches its commit, since the cache compares full
  OIDs in lowercase; records keep the case they were written in. Until
  the pinned release of a data repository moves past this one, its
  `link-commit` still records `--oid` as given.
- **Complete Claude Code transcript Runs** (#145). Reports now drop
  `transcript_unrecorded_calls` from a Run whose Claude Code transcript
  coverage proofs pass every check: nothing pending in any selection,
  every transcript request of the Run listed by a proof of the Run, no
  unanswered attempt, no launch still running, every subagent its
  requests launched imported whole into the Run with the same bounds and
  every launch of it ended at the reply that hands its result back, with
  the usage and tool-call count the launch reports, or past the Run's
  upper bound with the rest imported up to that reply in any Run, the
  compaction log read where the harness writes the session and each of
  its calls in a selection imported into the Run, every compaction
  boundary matched by an answered call of the same session in any Run,
  and only measured entry points on every main proof with
  requests: `sdk-cli` from 2.1.352, and `claude-desktop` and the
  interactive CLI (`cli`, also when the Desktop app's terminal panel
  starts it) from 2.1.353, not an unknown one. The proofs of one file and
  selection count together, and a later launch never withdraws an
  earlier one's end, so the order of imports never matters. A proof
  that `art run finalize` writes at a deferred Run's cutoff replaces the
  proofs of the range it closes, the one it names by file, session and
  bounds, each of them when the range was imported with several upper
  bounds, so a deferred Run can be complete too: the replaced proofs keep
  the requests they published, and what they state of the rest of their
  range, past the cutoff too, gives way to the proof at the cutoff. When
  the compaction log was gone at `art run finalize`, importing the main
  transcript and the log again up to the cutoff, once it is back, settles
  its calls: the proof of such an import states `after_cutoff`, and any
  import into a Run now states `null` for a log that lost a call the Run
  saw. Such a Run ended as `complete` is a complete Run: its totals and
  request count are exact, and it leaves `lower_bound_runs` for
  `complete_runs`.
  A subagent launched in the background reports no final reply, a copy
  of a transcript cannot show its session's compaction log, and a copy
  that lacks part of a subagent's file proves nothing of it, so such Runs
  stay lower bounds. Report results change for existing Runs only
  once their files are imported again with this release; Runs without
  proofs, including every Run imported before it, keep the lower bound as
  before, and nothing published is rewritten. `art report doctor` adds
  `coverage_checks` to a Run that keeps the gap
  (`coverage_proof_missing`, `selection_pending`, `requests_unproven`,
  `unanswered_attempt`, `subagent_unproven`, `compaction_unproven`,
  `compaction_unmatched`, `engine_unverified`) and shows examples under
  `Transcript checks`, which count as no item. Other sources keep their
  gaps. The derived SQLite cache rebuilds automatically from layout 27 to
  28.
- **Transcript coverage proofs** (#145). Each `art ingest claude-code`
  import now writes, beside the records it publishes, one
  `transcript_coverage` record for each session of the file: counts and
  digests only, never usage, prompts or native IDs. Every proof states its
  selection (`since_ms`, `until_ms`, `finalize`, and `cutoff` with
  `replaces_until_ms`, the upper bound the range had before, when
  `art run finalize` closed it at a deferred Run's cutoff), a digest of each request
  record the import published for the session and the requests of the
  session it left pending. For the main transcript it adds the unanswered
  attempts among them, digests of the subagents that selected requests
  launched, of each of their launches numbered by its place among that
  subagent's launches and, for each launch that finished, of its end as
  the launch reports it (usage of the final reply and tool-call count),
  the Agent calls still without a result, the segment root of each
  selected compaction boundary, whether the session compacted, the calls
  of its compaction log in the selection (empty when the transcript is
  the session's own `<session>.jsonl` in the harness's own `projects`
  directory, in `CLAUDE_CONFIG_DIR` or `~/.claude`, in the directory
  named after the session's working directory, an engine from 2.1.340
  wrote it and it has no log; `null` when the import cannot tell, such as
  for a copy, even in a directory of the same name, another file of that
  directory, a log `art ingest claude-code` would refuse, a file in its
  place that is not the session's compaction log, such as a transcript or
  another session's log, or, when `art run finalize` reads the range
  again, a log that no longer holds a call the Run saw in it), and each
  entry point with its engine version, `unknown` where a record names none; for a subagent
  file, its ID, the end of each launch it published (the reply that hands
  the result back, numbered by its place, with the tool calls up to it),
  the records whose parent the file lacks, and whether a request of the
  file starts after the selection; for the compaction log, the segment
  root of each answered call, once per call, and each call it published.
  `art validate`
  checks each kind for its own fields. Its identity names the Run and the
  digest of its content, so the same import of the same content writes
  nothing, while `events_written` counts a new proof, so an import that
  only leaves units pending now reports one record written. A preview
  writes and reports none. `art run finalize` reads each range where its
  file is and writes its proofs with its records, counted in
  `events_written`. This is a schema change: `art validate` of
  earlier releases rejects the new event type, so a data repository moves
  its pinned release to this one before it publishes a Run that holds
  one. The definition of a Run's usage, Agent work calls only, is in
  `docs/architecture.md` section 3.6.
- **Uncollected tail** (#134). A Run that imports its own Claude Code
  session ends while the request that runs the import is still in flight.
  Preview and import now report `pending_tail_only`, true when everything
  pending belongs to the last request of the file, and an import into a
  Run that has not ended records what it left pending for each file and
  range in the Git directory of its worktree (`<git-dir>/art/pending/`,
  never published, removed when the Run ends or its pointer is cleared),
  confirmed only after the import commits, for the mark that import made,
  and bound to the content it read; both steps run under the Run's write
  lock, and an import whose file changed after it read it leaves its
  selection stale until it is imported again. A record that cannot be
  marked before the commit stops the import. Such a
  Run ends with `--completeness partial --gap-reason uncollected_tail`,
  which `art run end` checks against those records while the Run's file is
  locked: it refuses the reason without `partial`, without a recorded
  import, while a record is unconfirmed or was read at an earlier content
  of its file, when nothing is pending, or when anything pending is not the
  tail of its file. `run_ended` records it as
  `missing_response_records,uncollected_tail`, so a release that does not
  know the tail, such as 0.8.0, still leaves the exact totals unknown.
- **Pending units refuse a complete end** (#134). `art run end` now refuses,
  with exit code `2`, to end a Run while the records of its worktree hold
  pending units or an unconfirmed record, unless it ends as `partial` with
  `missing_response_records` (`pending_units_at_end`). It used to end the
  Run with no warning. A gap reason of `uncollected_tail` without
  `partial` is refused before any Run is resolved.
- **Lower bounds apart from gaps** (#134). `art report doctor` lists in
  `lower_bound_runs`, apart from `completeness_gaps`, the Runs that miss
  nothing but lower bounds: ended as `complete`, or as `partial` with a
  reason, and with no reason in their effective coverage other than
  `transcript_unrecorded_calls`, `otel_delivery_unconfirmed` or
  `uncollected_tail` with its `missing_response_records`, read as recorded:
  `art run restore` copies a declared reason unchecked. Every Claude Code
  transcript Run without another gap
  moves there. They count as no doctor item; `--compact` adds
  `lower_bound=<N>` to the doctor row, and `art report summary` adds
  `lower_bound_runs`. Scripts that read every partial Run from
  `completeness_gaps` read both arrays now. Existing records are not
  changed; a Run ended as `missing_response_records` before this release
  stays among the gaps.
- **Deferred end** (#135). `art run defer` ends nothing yet: it records
  what the active Run needs to be closed after its session stops writing,
  in the Git common directory of the repository
  (`<git-common-dir>/art/deferred/`, never published), closes every
  recorded range at a cutoff, checks that each file still begins with the
  content its import read, which must name its session, and binds it to the file's length and SHA-256,
  and releases the worktree's pointer. `art run finalize --run <RUN_ID>`,
  from any worktree of the repository, imports every recorded range again
  with `--finalize` from the bound file and writes them with the end in one
  transaction, ending the Run as `complete` only when nothing is left
  pending or without a terminal record; otherwise it writes nothing and the
  Run stays open, or ends as `partial` with `missing_response_records`
  under `--allow-partial`. Until then `art ingest` into the Run fails.
  `art run deferred` lists the waiting Runs. Only Runs that hold nothing
  but Claude Code transcript imports can be deferred, and only `finalize`
  ends one as `complete`: `art run end` ends a deferred Run as `partial` or
  `unknown`. The pending records of each import now also keep its producer
  and source anchor and the length of the content read, and their locks,
  like the deferred records', are operating-system file locks that a crash
  does not leave held.
- **Inverted time range** (#135). Imports and previews of Claude Code
  transcripts and OTel logs now reject `--since-ms` after `--until-ms`
  (`inverted_range`) instead of selecting nothing. Published records are
  not affected.
- **Runs without an end in doctor** (#135). `art report doctor` lists in
  `open_runs` the Runs that started more than a day before the report and
  have no end, each counted as an item; `--compact` adds `open=<N>` to the
  doctor row after `lower_bound`.
- **Prebuilt binaries** (#139). Each GitHub Release attaches `art` for
  Linux on `x86_64` and `aarch64` (glibc 2.35 or later), macOS on Apple
  silicon and Windows on `x86_64`, each as `.tar.gz` (`.zip` for Windows)
  and as `.tar.zst`, with their SHA-256 digests in `SHA256SUMS`. The
  release workflow builds them from the release commit before it publishes
  anything, and GitHub attests each archive and the executable in it, which
  `gh attestation verify` checks. The release notes show how.
  `cargo binstall agent-run-tracker` installs it, or builds from source
  where there is no archive. Other systems, such as Intel Macs, install from
  source with `cargo install`.
- **Pinned release** (#138). `art report doctor`, `art run start` and
  `art publish` compare this build with the release that the data
  repository pins in `art-version.json`, read from the default branch of
  its remote (`origin`, or its only remote) or, for a publication, from its
  baseline commit before anything is pushed. A build of another version or
  commit, one with changed inputs, or one from a Cargo package that Cargo
  did not download from crates.io gets a note with the command that
  installs the pinned release, and `art_pin` in the JSON; so does a data
  repository whose remote's default branch cannot be read. No command is
  refused. `art report doctor`
  always reports `art_pin`, and counts it as an item when the build does
  not match.
- **Build origin** (#137). `art --version` now tells builds of the same
  version apart. After the version it prints the commit and its UTC date,
  such as `(0fc14f4 2026-12-18)`, adds `-dirty` when a build input differs
  from that commit, and prints `(crates.io)` for a build of the package
  that Cargo downloaded from crates.io, `(registry)` for one from another
  registry, such as a mirror, `(package)` for a build of another package,
  such as a local `cargo package`, or `(source unknown)` otherwise. `art version` and `art --json version` list
  the details. The values are self-reported and do not prove provenance.
  Scripts that compare the whole `art --version` line with `art <VERSION>`
  need to match its prefix instead.
- **Model registry**. The [models.dev](https://models.dev/models.json?type=all)
  snapshot adds 20 IDs, bringing the total to 736. It includes
  `google/gemini-helium`, which Antigravity reports as `gemini-helium-high`
  for the execution turns of Plan+Execute runs (#130). All existing IDs and
  aliases remain available. Projects that check model IDs must upgrade their
  registry dependency to recognize the new IDs.

  - `abacusai/smaug-flash`
  - `affine/affine-i-9b`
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
  - `sensenova/sensenova-6.9-flash`
  - `stepfun/stepaudio-3-chat`
  - `substrate-ai/orion-plus-27.1`
  - `tether/visionpsy2-850m`
  - `typesafe/jev-1.16.0`
  - `xiaomi/mimo-v2.6-pro-mopd`
  - `xiaomi/xiaomi-ocr-0`
- **Public reference pricelist** `2026-12-19`. Price `google/gemini-helium`
  from 2026-12-18 at the Gemini API standard paid-tier rates: $1.50 input,
  $0.075 cache read and $7.50 output per 1M tokens. Like other Gemini 4
  models, its cache writes cost 1.0x input until 2027-01-12 and 1.25x
  ($1.875) from then on. Reports now recompute these requests read-only
  instead of listing the model under `unregistered_models` and
  `pricing_gaps` (#130).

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
