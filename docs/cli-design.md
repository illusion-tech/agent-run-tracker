# `art` CLI Design

This reference describes the CLI in this checkout. The worktree lock and
`run clear-ended` were added after the `v0.2.1` tag. Builds reporting the same version
may differ, so check the installed revision. For a portable workflow, see the
[Agent Run Tracker Skill](../skills/agent-run-tracker/SKILL.md).

> **Contract Boundary**: The normative telemetry data contract (`schema_version = 1`, Run ID format, token normalization, deduplication semantics, and public redaction redlines) is currently maintained upstream in [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md). This document covers the `art` CLI product design and avoids duplicating the upstream contract.

## 1. Design Principles

1. **Short, memorable command name**: Package and repository are named `agent-run-tracker`; the installed CLI binary is **`art`** (`[[bin]] name = "art"`).
2. **Worktree-isolated state**: Multiple Git worktrees running parallel agents must never collide. Active run context lives inside `<git-dir>/art/active-run.json` (untracked by Git, automatically isolated per worktree).
3. **Human-first terminal output, script-first `--json`**: Every command supports global `--json` for structured machine consumption and `--quiet` for low-noise scripting.
4. **Fail closed on contract violations**: Invalid Run IDs, redaction violations, or schema mismatches abort writes and return a dedicated validation exit code (`2`).

## 2. Global Options & Configuration Precedence

```text
art [--data-repo <PATH>] [--repo <NAME>] [--json] [--quiet] <COMMAND>
```

The repository key selects a subdirectory within the data root. Neither the
Git remote nor the task ID sets these values. Resolution depends on the
command, with the highest priority listed first.

| Command | Destination |
| --- | --- |
| `run start`, `run list`, `sync`, `report`, writes with explicit `--run` | Global flags → nonempty `ART_DATA_REPO` / `ART_REPO` → user defaults. An unset repository key falls back to `laneflow`. A missing data root is an error. |
| `run link-commit`, ingestion and `run end` without `--run`, plus `run clear-ended` | Use the active pointer. Environment and user defaults do not override it. Conflicting destination or month flags are rejected. |
| `validate` | Positional `DATA_REPO` → global `--data-repo` → nonempty `ART_DATA_REPO` → `default_data_repo` → current directory. |
| `run status`, `ingest inspect` | Status reads the worktree pointer. Inspect parses the supplied file without appending events. |

Repository keys are relative to `data/v1/repos`. Both `demo` and `org/demo`
are supported. Separate components with `/`. Empty components, `.`, `..`,
backslashes and drive prefixes are invalid. For case variants that resolve to
the same directory, ART uses its existing spelling. Distinct directories on
a case-sensitive filesystem retain their own identities. When reading a key
whose directory is absent after a Git clone, ART accepts a unique match for
the full key ignoring ASCII case. Multiple matches are an error. For writes,
use the directory's actual spelling to avoid creating a separate repository.

Reports and index rebuilds scan the selected repository's own `runs/`, `prs/`
and `tasks/` directories. A nested repository such as `org/runs` has its own
record directories. Its records and errors stay out of reports for `org`.
Writes, validation and reports use the existing spelling of these directories,
including an uppercase name such as `PRS` shared with `org/PRS`. If distinct
case variants both contain records for the parent, ART reports the conflicting
sources and refuses to write. Records inside a child's own sections belong
to that child.

A section can be a symbolic link to an existing archive directory within
the data repository, for example `demo/prs` pointing to `archive/prs`
under the data root. ART checks the record against the section's logical
path. Keep archives outside `data/v1` and give each section a separate
directory. Two archive targets cannot be the same directory or contain one
another. ART compares the resolved paths, so `archive/reviews/mobile`
conflicts with `archive/reviews`, while `archive/reviews-mobile` can coexist
with it. Dangling links and targets outside the data root are rejected.

The same rule applies to a linked PR number range such as `prs/0000-0999`.
Even if two repositories have separate `prs` directories, they cannot share
the directory for a number range. If `data/v1/repos` is itself a link,
keep independent archives outside its resolved directory as well. Before
any PR write, ART checks for other links to the destination, including
links inside archived `prs` directories.
This requires directory access across the data repository even when writing
through an ordinary directory. Archive writes also check section ownership.
If ownership cannot be verified, the write fails.

Whole-root validation reports the conflicting paths and exits with code 2
before counting records. To repair a shared PR directory, check the `repo`
and `pr_number` in each original JSON file. Separate the targets, restore
each record to its own repository and validate again. Reports, `run list`
and index rebuilds check only the selected repository's sources. Each read
reuses the resolved directories for that scan only.

Run files belong in `<repo>/runs/YYYY-MM/<run_id>.jsonl`. The year must be
four ASCII digits from `0001` to `9999` and the month two from `01` to `12`.
ART checks the month before starting or updating a Run. Validation and
rebuild report the path of older records in malformed buckets such as
`runs/2026/12/`. For a finished Run, confirm the month and move the
intact file to the correct directory without overwriting an existing record.
Run `art validate` and `art sync rebuild` to check the event counts.
If a worktree still has an active pointer, follow the
[month migration steps](#migrate-an-older-run-month) before moving any files.

Validation is read-only and covers the whole selected root. An unset,
empty or whitespace-only `ART_DATA_REPO` is ignored. A missing root,
an unreadable directory or file, or a failed metadata lookup anywhere
under `data/v1` stops validation with exit 1. ART reports the failing path
without trying another root or reporting success for a partial scan.
Invalid records return exit 2. A readable directory without
`data/v1` can pass with zero files, so check `files_checked` and
`events_checked` against the expected records.

The `v0.2.1` release skips `ART_DATA_REPO` during validation. To select
the same root across versions, run `art --json validate <DATA_REPO>`.

Validation accepts native filesystem paths that cannot be represented
as UTF-8. `run start` checks the canonical root stored in the pointer,
so a non-UTF-8 symlink name can resolve to a valid root. Commands that
return a record path in JSON check it before writing or clearing a pointer.
An unrepresentable JSON path causes exit 1.

`sync rebuild` checks the output database path before deleting the old
cache. To read from a non-UTF-8 data root, select a UTF-8 cache path with
`--db` or `default_db_path`. Reports and `run list` omit the cache path
from their results and accept native cache paths on Unix. On Windows the
SQLite driver requires UTF-8, so ART checks the path before deleting a cache.

Use both global flags when starting, syncing or querying a project.
Use the subcommand's `--db` only for a disposable cache. `report` and
`run list` delete and rebuild the selected file (`--db` or
`default_db_path`), or use memory if neither is set.

A nonempty `ART_CONFIG` selects the config file. Otherwise `art` uses
`~/.config/art/config.json`. Example fields are shown below.

```json
{
  "default_data_repo": "<local-data-root>",
  "default_repo": "demo",
  "default_db_path": null
}
```

## 3. Worktree Active Run Pointer

`art run start` checks `git rev-parse --is-inside-work-tree --git-dir`
and writes `<git-dir>/art/active-run.json`. Bare repositories and Git
metadata directories are rejected before any write.

- Stores `run_id`, `session_id`, `task_id`, `role`, `harness_id`, `harness_version`, `started_at_ms`, `year_month`, `repo`, and `data_repo`.
- Start creates the data root if needed, resolves links and `..`, and uses the resulting canonical path for both the JSONL and the pointer. Changing a link or removing the original working directory cannot redirect the active run. An optional `--data-repo` must still resolve to the saved directory.
- On Windows, start rejects drive-relative paths such as `C:records`. Use an absolute path or a relative path without a drive letter.
- Check `art --json run status` before and after starting. If a run is active, verify ownership and resume it or use a separate worktree. Never end an unrelated run to free the pointer.
- For saved-run imports and commit links, pass the original `--repo`, `--data-repo`, `--run` and `--year-month`. With explicit `--run`, the month defaults to the current UTC month.
- Codex CLI and Claude Code imports also need the saved run's original ART `--session`. Otherwise 0.2.1 can take the session from an unrelated active run or generate a fallback. Keep native Desktop session IDs private.
- For normal completion, end from the original worktree without `--run` and verify the pointer clears. With `--run`, specify the original destination and month. Explicit end leaves the pointer untouched.

Both forms of end require a unique matching `run_started` in the target
JSONL and use its timestamp to calculate elapsed time. Before writing
a new terminal event, the CLI checks the system clock against that
timestamp. If the clock is behind, end exits 1 and leaves the JSONL and
pointer unchanged. Retry once the clock has caught up. Never edit the
saved start to work around a clock error.

Explicit end accepts caller-assigned event keys from the Rust API, such
as `persist:start`. Clearing a worktree pointer requires the CLI's own
start and end keys, timestamps and producer identity.

The `v0.2.1` release can silently record zero elapsed time on explicit
end without a matching active pointer. The portable Skill retains its
[saved-run safeguards](../skills/agent-run-tracker/references/reconciliation.md#recover-a-saved-run)
for older builds.

### If the data branch changes during an import

Implicit imports and commit links require the original JSONL. After
parsing the input, ART takes the Run lock and checks the recorded start
against the pointer. It checks the original bytes again before replacing
the file or reporting that all events were duplicates. End and pointer
cleanup also require the original record.

If the file disappears or changes, keep the pointer. Restore the data
branch containing the original JSONL. Verify it against `art --json run status`
and retry the same command. Do not create an empty JSONL or
add `--run` to bypass the check. An explicit import or commit link can
create a file. A producer ID registered before a failed commit can be
reused on retry.

Avoid switching data branches while ART is writing. Git does not honor
the Run lock and can change a path between the final check and rename.

### Startup and failure recovery

Start, implicit end and `clear-ended` take an exclusive
`<git-dir>/art/active-run.json.lock` before reading the pointer, then take
the Run file lock. Each linked worktree has its own pointer lock. Start
returns exit 1 without writing a new run if the Git directory cannot be
resolved, the lock is held, or a pointer exists or cannot be read.

Start writes the new `run_started` record and atomically publishes the
pointer. If publication fails, it attempts to remove only that new record
while still holding both locks. Check the diagnostic and `art run status`.
Retry only after fixing the cause and confirming rollback and an idle
worktree. If rollback failed, preserve the reported record for recovery.

An interrupted process can leave a lock or a record without a pointer.
Have the worktree owner check running processes, the pointer and the JSONL
before clearing a stale lock. Never bypass a live lock or discard a damaged
pointer. The released `v0.2.1` binary does not honor the worktree lock and can
silently replace a pointer. Avoid mixing binaries in a worktree.

### Release a pointer after the run ended

Explicit end leaves the pointer in place. An interrupted implicit end can
also leave a pointer after writing `run_ended`. In the original worktree,
check `art --json run status` and the JSONL at the saved destination.
Confirm ownership and set `$run` to the original ID. For an older pointer
with a relative data root, return to the directory used at start.

```sh
art --json run clear-ended "$run"
art --json run status
```

Cleanup requires one matching `run_started` and one subsequent `run_ended`
in the saved Run file. It verifies the ID, session, task, role, harness,
version and start time. An open run, different pointer or ambiguous record
stops cleanup. Success returns `already_ended: true` with the saved
`status`, `ended_at_ms` and `wall_time_ms`. The JSONL is unchanged.
Verify `active` is null before starting again.

An implicit end with the same status also recognizes an existing terminal
event and preserves all its fields. Use `clear-ended` for recovery because
it requires the expected ID and can never append a terminal event.

### Migrate an older Run month

If an older build started a Run with a nonstandard month, finish it before
upgrading. Work in the original worktree, using the same build and data
branch that started the Run.

1. Check `art --json run status` and confirm the original Run and JSONL.
   When the work is complete, use implicit `art run end` with its actual
   status and coverage. Verify `active` is null and the file has one end event.
2. With writers stopped, move the complete JSONL into the correct `YYYY-MM`
   directory. Stop if another copy exists. Upgrade ART, then validate the
   data and check the rebuilt event count.

If already upgraded and the intact file has moved from `YYYY/MM` to
`YYYY-MM`, verify that the old path is absent. If the Run is still open,
finish it explicitly with the original `--data-repo`, `--repo`, `--run`,
the corrected `--year-month` and the actual outcome. In the original
worktree use `art run clear-ended <RUN_ID>` and check `art --json run status`.
Only this cleanup command accepts the old split month in the pointer.
It still checks the original identity and terminal event and refuses to
clear while both files exist. It never moves files or rewrites the JSONL.

### Recover an older Windows pointer

If the pointer stores a drive-relative root such as `C:records`, return
to the original working directory on that drive. Verify ownership and
locate the original JSONL. Set `$data` to its absolute data root and
`$run` to the saved Run ID. For a run with an existing terminal event, use

```sh
art --data-repo "$data" --json run clear-ended "$run"
art --json run status
```

For an open run ready to finish, supply the same absolute `--data-repo`
to implicit `run end` with the actual outcome and coverage. Both commands
require the old path to resolve to the supplied directory and the original
record to match the pointer. Stop if the directory cannot be established
or if events were split across files. Never edit the pointer to bypass a check.

## 4. Command Tree

### Top-Level Setup & Validation

- `art init --data-repo <PATH> [--repo <NAME>] [--db <PATH>]` — replaces the selected user config. Omitted `--repo` defaults to `laneflow`. Explicit flags on other commands allow use without `init`.
- `art new-id` — generates a contract-compliant `run_<26-char lowercase Crockford Base32 ULID>`.
- `art validate [DATA_REPO]` — validates all JSONL/JSON records under the target data repository for schema compliance, Run ID syntax, redaction rules, and global `ingest_event_id` uniqueness. Earlier builds could write the same native event to one run twice under different `ingest_event_id` values after a log was moved. Identical copies are returned as `warnings`, do not fail validation and are counted once in reports. Copies with differing content are errors; reports exclude all of them and list the run as having uncertain coverage.

### Run Lifecycle (`art run`)

- `art run start --harness <ID> [--role <ROLE>] [--harness-version <VER>] [--task <TASK_ID>] [--parent <RUN_ID>] [--session <ID>] [--year-month <YYYY-MM>]`
  - Roles: `implementation`, `review`, `research`, `verification`, `triage`.
  - Requires an idle Git worktree. Records `run_started` with the current `HEAD` as `base_oid` when available.
- `art run status` — displays the current worktree active run (or `{"active": null}` with `--json`).
- `art run link-commit [--oid <SHA>] [--role primary-author|contributing] [--pr <N>] [--run <RUN_ID>] [--year-month <YYYY-MM>]`
  - Defaults `--oid` to current `HEAD` and `--role` to `primary-author`.
- `art run end --status <STATUS> [--completeness <LEVEL>] [--gap-reason <TEXT>] [--known-wait-ms <MS>] [--run <RUN_ID>] [--year-month <YYYY-MM>]`
  - Status can be `succeeded`, `failed`, `cancelled`, `aborted` or `incomplete`.
  - Completeness can be `complete` (the default even without an import), `partial` or `unknown`. Supply a non-sensitive gap reason for missing data.
- `art run clear-ended <RUN_ID>` — clear the matching pointer of a verified ended run in this worktree.
- `art run list [--task <TASK_ID>] [--status <STATUS>] [--db <PATH>]` — lists historical runs from a freshly built index.

### Log Ingestion (`art ingest`)

- `art ingest codex --file <PATH> [--run <RUN_ID>] [--session <ID>] [--producer-id <ID>] [--counter-start <STR>] [--from-ordinal <N>] [--to-ordinal <M>] [--finalize] [--year-month <YYYY-MM>]`
- `art ingest claude-code --file <PATH> [--run <RUN_ID>] [--session <ID>] [--producer-id <ID>] [--year-month <YYYY-MM>]`
- `art ingest antigravity --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--from-step <N>] [--to-step <M>] [--since-ms <MS>] [--until-ms <MS>] [--finalize] [--year-month <YYYY-MM>]`
  - `--producer-id` defaults to an opaque `prod_<26-char-ulid>` persisted locally in `producers.json` alongside `config.json` (never written to the public data repo). `producers.json` maps `(run_id, adapter, canonical_source_file)` to the producer. The sibling `producer-contents/` directory holds one file per run, adapter and first non-empty line. It records, for each imported source path, its producer and a cumulative fingerprint at the end of each line. A log reuses a producer only if its content shares a line-wise prefix with the content of **every** path recorded for that producer (identical, or one is a prefix of the other). A copy of the same log, a copy truncated at the tail, or the grown original therefore reuses the producer even at another path. A log that diverges from any of them keeps a separate producer, even if it was first imported while it held only the shared header. Line endings are normalized, so an LF log and its CRLF copy have the same fingerprints, and a final record without a trailing newline counts as a line. A path whose new content no longer shares a prefix with its own record keeps its producer, so a log overwritten in place still hits the conflict check. Re-importing a log after cutting its tail in place keeps the longer recorded fingerprint. Older registries with only path keys keep working. The registries are private and never written to the public data repo.
  - Registries written before this version contain only path keys. Before moving or copying a log that was already imported, re-import it once from its original path with this version, or pass the original `--producer-id` at the new path. Otherwise the first import from the new path is treated as a new source.
  - Writes are **idempotent and conflict-checked by `ingest_event_id`** at the JSONL layer: events already present in `<run_id>.jsonl` with identical content are skipped (`events_skipped_duplicate`), while a same-key collision with different content fails closed with exit code `2` without mutating disk.
  - Events that carry a native event ID (`native_event_id`, currently Claude Code) are also checked by native identity within the run: source, event kind and native ID. Only `stream-json` `result` summaries, which are split per model, add the model; for other requests a different model is a conflict. An event whose native identity or `ingest_event_id` is already present is skipped when its content matches apart from producer-derived IDs (`ingest_event_id`, request and tool-call IDs, producer), so an explicit different `--producer-id`, a log cut at the head and a head-cut replay with the same producer add nothing. `events_skipped_native_duplicate` reports skips that were recognized despite such differences; they are included in `events_skipped_duplicate`. A match with different content fails closed with exit code `2`.
  - When a native event of the import matches an existing one, the import comes from the same log. Its events then record the producer of the first matching event in `provenance` and counter stream keys (their `ingest_event_id` is unchanged), so a later part that overlaps only this import still finds the log's counter streams. Cumulative snapshots continue the matching existing counter stream and are differenced from its high-water mark.
  - A counter stream that first appears in the import is counted from zero when the import continues the existing data (its first native event is already present), when the same file grows, or when the import is unrelated to the existing data. Its first snapshot is marked `missing_initial_baseline` and only sets the baseline when the import overlaps the existing data but begins before it, or when the import carries native event IDs and the run already has a stream of the same shape (identical apart from the producer) that cannot be shown to come from the same log. Sources without native event IDs cannot tell a non-adjacent part from an independent log; their new streams count from zero.
  - Importing a log once, importing it after each append, or importing head-cut parts that each overlap the previous ones by at least one event therefore produces the same report.
  - `stream-json` `result` summaries are checked per result UUID: a result may come with only total usage (model `unknown`) or split per model. If the models differ from those already recorded for the UUID, matching usage totals are skipped as the same result and differing totals fail closed with exit code `2`.
  - Requests that carry only `native_message_id` are skipped when another producer already recorded the same message with the same content, which identifies a copied log.
  - Claude Code request IDs derive from the native event ID when one exists, so a head-cut log imported with the original `--producer-id` gets the same request IDs as the original. If two different events of one run would still receive the same request or tool-call ID, the import fails with exit code `2`; `art report doctor` lists such collisions found in older data as `entity_id_collisions`.
  - Codex, Claude Code and Antigravity positions count a CRLF line ending as one byte, so IDs of LF logs are unchanged and a CRLF copy of an LF log gets the same IDs. A CRLF log imported by an earlier version used different positions. Codex and Claude Code imports of a CRLF log also compute the earlier positions and skip events already recorded under them, so such a log can be re-imported and continued after upgrading.
  - Codex and Antigravity logs have no native event IDs. Import the whole log or a copy truncated at the tail; use `--from-step` / `--to-step` on the original file instead of cutting the head.
- `art ingest inspect <codex|claude-code|antigravity> --file <PATH>` checks parsed events for redaction violations without appending them. Use the same range and finalization options for preview and import.

Both Codex commands identify the `source`. A nonempty unrecognized or mixed
log fails validation with exit code 2. A recognized log with no completed
events can succeed. Desktop supports inclusive ordinal bounds and
`--finalize`. The CLI format rejects these options and uses `--session` and
`--counter-start` for cumulative counters. Antigravity uses step/time bounds.
See [Desktop import and replay](adapters.md#codex-desktop) for the range,
baseline and pending-tool rules.

### Synchronization (`art sync`)

- `art sync pr --pr <N> --pr-range <A..B> --main-range <C..D> [--git-repo <PATH>] [--task <TASK_ID>] [--rework-rounds <N>] [--first-review-passed <BOOL>]`
  - Writes `original_oid -> main_oid` mappings to `data/v1/repos/<repo>/prs/<thousand-bucket>/pr-<N>.json`. Check `resolved` against `total_commits` even on success.
  - Sync uses local Git history. Supply `--rework-rounds` for the verified number of review rounds that led to revisions. Use `0` for confirmed zero rounds. Set `--first-review-passed true` or `false` from the first independent review. Each omitted value is written as `null`. Repeating the command replaces the PR record, so supply all known values again.
  - Resync requires a readable, writable regular file. ART parses the existing record, checks that its repository and PR number match the destination, and rechecks the original bytes before replacing it. Resolve any identity conflict or unreadable record before retrying. The same rules for historical repository spelling apply as for reports.
  - Unix replacements preserve the owner, group and read, write and execute permissions. On Linux, ART also restores and verifies the POSIX access ACL before writing content. If the initial lookup reports no ACL (`ENODATA`) or no support for it (`EOPNOTSUPP`), ART still verifies ownership and permissions. All other ACL errors stop the replacement.
  - Validation and index rebuild check the repository key, record directory, thousand-bucket and filename against the recorded PR identity. They also recognize PRs misplaced under `tasks/`. A conflict reports the actual and expected paths and stops the PR import.
  - In schema v1, `review_rework_rounds` is a required key with a `null` or unsigned 32-bit integer value. Earlier builds, including the `v0.2.1` release, defaulted to `0`. Reports count stored zeros as zero rounds. Only review history can distinguish an old default from a confirmed zero. Update readers and validators that require an integer before sharing records with `null`.
- `art sync task --issue <N> --task <TASK_ID> [--status closed] [--note <TEXT>]`
  - Records closure metadata for non-PR tasks (e.g., research/review issues) into `data/v1/repos/<repo>/tasks/<thousand-bucket>/task-<N>.json`.
- `art sync rebuild [--db <PATH>]`
  - Deletes and idempotently rebuilds the local SQLite derived cache from JSONL/JSON source files.

### Reporting & Diagnostics (`art report`)

- `art report task <TASK_ID> [--db <PATH>]` — task-level token totals (preserving `n/a` when unknown), model/effort distribution, logical vs. attempt tool counts, cumulative vs. active union tool time, coverage/completeness, and per-run breakdown.
- `art report summary [--db <PATH>]` — cross-task aggregate counts and model/effort request distribution. `total_tasks` counts distinct nonempty task IDs across runs and synced PRs.
- `art report doctor [--db <PATH>]` — lists runs with non-`complete` coverage (`completeness_gaps`), commit links missing `main_oid` (`unresolved_commits`) PRs with unknown rework counts (`missing_rework_rounds`, identified by repository, PR number and optional task) runs containing identical native events written more than once (`duplicate_native_events`, with the number of extra copies that reports ignore) runs whose copies of one native event disagree (`native_event_conflicts`, with the number of events excluded from reports; duplicates also cover message-only requests copied from another producer and equivalent versions of one `result`) and runs where different events share a request or tool-call ID (`entity_id_collisions`, with the number of events excluded). A task with excluded events in any run, including a run with no other usage, reports `excluded_conflicting_events` in `coverage_warnings`, `request_count_known = false` and unknown complete totals; observed totals keep the events that were counted.

A partial request or logical tool call makes the Run's effective coverage
partial in all three reports and `run list`, even after `run end` declares
complete coverage. This also applies to existing records. Missing input or
output leaves that full token total unknown. An omitted cache-read, cache-write
or reasoning count also leaves the corresponding subtotal unknown.
`observed_input_tokens` and `observed_output_tokens` retain the known portions
of input and output. A missing latency or tool status does not erase measured
tokens.

The task and summary reports include `pr_rework`. Each synced PR counts once,
even without a linked run. The task report uses the PR's `task_id`. The summary
also includes unassigned PRs in the selected repository.

| Field | Meaning |
| --- | --- |
| `zero_round_prs` | PRs with a recorded count of zero |
| `reworked_prs` | PRs with a positive count |
| `unknown_prs` | PRs whose count is `null` |
| `observed_rounds` | Sum of known counts, or `null` (`n/a` in text) if none are known |

For a rework rate over known outcomes, the denominator is
`zero_round_prs + reworked_prs`. The rate is undefined if this is zero.

## 5. Exit Code Contract

| Exit Code | Meaning | Typical Causes |
| --- | --- | --- |
| `0` | Command completed | Check coverage, mapping and validation counts separately. A root without `data/v1` can pass with zero files. |
| `1` | Runtime error | Missing data root or active run, unreadable input, Git or SQLite error |
| `2` | Validation failure or argument parsing error | Invalid ID, conflicting events, redaction violation or invalid option value |

With `--json`, application errors have a `kind` of `runtime` or `validation`
on stderr. Argument parsing can fail before JSON handling. Check the diagnostic
locally and stop publication on any error.

## 6. Deferred to v0.3

- `art wrap -- <CMD>...`: Automatic subprocess wrapper that starts/ends a run and ingests child harness output on exit.
- `art listen-otel`: Local OTLP/HTTP collector endpoint for real-time streaming from OTel-capable harnesses.
