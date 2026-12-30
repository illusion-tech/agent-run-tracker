# `art` CLI design

Use the [command tree](#4-command-tree) for syntax or the
[portable Skill](../skills/agent-run-tracker/SKILL.md) for the end-to-end
workflow. Check [`art version`](#build-origin) when builds differ.

| I want to… | Start here |
| --- | --- |
| Configure a project or recover a worktree | [Destination](#destination-and-configuration) · [Active Run](#startup-and-failure-recovery) · [Pinned release](#pinned-release) |
| Record a session | [Start](#start-a-run) · [Select a source](#log-ingestion-art-ingest) · [Preview](#preview-identity-and-selection) · [End](#end-a-run) |
| Switch T3 engines or recover missed work | [T3 timeline](#collect-a-t3-task-across-engines) · [Handoff](#hand-off-a-worktree) · [Backfill](#register-missed-work) |
| Investigate a partial report | [Coverage](#effective-coverage) · [Pending records](#pending-records) · [Rejected evidence](#evidence-rejection-codes) |
| Check who did the work | [Members](#member-attribution-and-corrections) · [Reviews](#work-results-and-handoffs) · [Comparisons](#comparing-work-items) |
| Share records | [Validation](#validation) · [Synchronization](#synchronization-art-sync) · [Publication](#publication-art-publish) |

> **Contract boundary.** The normative telemetry data contract (event schema,
> Run ID format, token normalization, deduplication and public redaction) is
> maintained upstream in
> [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md).
> This document covers the design of the `art` CLI and does not repeat that
> contract.

## 1. Design principles

1. **Short command name.** The package and the repository are named
   `agent-run-tracker`; the installed binary is `art`.
2. **State per worktree.** Several Git worktrees can run agents in parallel
   without colliding. The active Run of a worktree is recorded in
   `<git-dir>/art/active-run.json`, which Git does not track and which each
   worktree has for itself.
3. **Readable by default, scriptable on request.** Every command accepts
   `--json` for structured output and `--quiet` for low-noise scripts.
4. **Fail closed on contract violations.** An invalid Run ID, a redaction
   violation or a schema mismatch aborts the write with exit code `2`.

## 2. Global options & configuration precedence

```text
art [--lang <auto|en|zh-CN>] [--data-repo <PATH>] [--repo <NAME>] [--json] [--quiet] <COMMAND>
art --json --minify [--data-repo <PATH>] [--repo <NAME>] [--quiet] report <COMMAND>
```

### Display language

The executable embeds English and Simplified Chinese.

```sh
art --lang zh-CN --help
art help report task
art report task --lang=en --help
art --lang auto --repo demo --data-repo examples/first-report report task 'gh:example/widget#42'
```

ART chooses the language before it opens the user configuration. The first
applicable choice wins:

1. **The option.** Give `--lang VALUE` or `--lang=VALUE` once, before or after
   the subcommand. The accepted values are exactly `en`, `zh-CN` and `auto`. A
   missing, unsupported or repeated value exits with code `2`, also when the
   repetitions stand at different command levels. Scanning stops at `--`.
2. **The environment.** `ART_LANG=en` or `ART_LANG=zh-CN` applies when the
   option is absent. An empty value, an unknown value and `auto` fall through.
   An explicit `--lang auto` skips this step.
3. **The system preference list, in order.** Case and Unix locale encoding
   suffixes are ignored, and underscores count as separators. Simplified
   Chinese is selected by `zh`, `zh-CN`, `zh-SG`, and `zh-Hans` with or without
   a region. English tags select English. Traditional Chinese and unsupported
   tags are skipped. On Unix, an effective `C` or `POSIX` locale, `C.UTF-8`
   included, selects English even when `LANGUAGE` is set. The effective locale
   is the first nonempty value of `LC_ALL`, `LC_MESSAGES` and `LANG`.
4. **English.**

The choice applies to help, Pretty reports, terminal messages and recovery
hints. It does not apply to:

- commands, flags, accepted values, paths, IDs and diagnostic codes, which
  keep their spelling;
- errors of native tools and unrecognized library diagnostics, which keep
  their source text;
- compact lines, JSON (minified reports and error objects included), bare IDs
  and version output.

`--help` displays help also with `--json`. ART redacts and selects evidence
before it translates, and never writes the language to the configuration or
to telemetry.

#### Adding a language

1. Copy the four files under [locales/en](../locales/en) and translate whole
   messages. Keep the message IDs and the named values, and use a grammatical
   selector where the language needs one. ART formats counts as exact integers
   before it inserts them.
2. Register the catalog and its system tags in
   [src/i18n.rs](../src/i18n.rs) and add the accepted CLI value.
3. Add the locale to the catalog, help and process tests. Help looks up a text
   by the full command path and argument ID, with a shared fallback per
   argument; keep a single clap tree.
4. Run `cargo test --locked --bin art` and
   `cargo test --locked --test cli_workflow i18n::`.
5. Check the sample reports in a live terminal, including terminal widths,
   untrusted data, warnings and unknown totals.

### Destination and configuration

A destination has two parts: the data repository, a directory that holds
`data/v1`, and the repository key, which selects a dataset under
`data/v1/repos`. Neither the Git remote nor the work item sets them. How a
command finds them depends on the command. In each row, the source listed
first has the highest priority.

| Command | Destination |
| --- | --- |
| [`preflight`](#workflow-preflight) | Both global flags are required. A conflicting worktree pointer stops the check. Neither the environment nor the config supplies a destination. |
| `run start`, `run restore`, `run list`, `run checkpoints`, `sync`, `report`, `publish`, explicit `--run` for `run end`, `run readiness`, `run link-task`, `run link-commit` and `ingest` imports, and `copilot watch` | Global flags → nonempty `ART_DATA_REPO` / `ART_REPO` → user defaults. An unset repository key falls back to `laneflow`. An unset data repository is an error. |
| `run end`, `run readiness`, `run link-task`, `run link-commit` and imports without `--run`; `run defer`; `run clear-ended` | The active pointer of the worktree. The environment and user defaults do not override it, and conflicting destination or month flags are rejected. |
| `run finalize` | The deferred record. `--data-repo` and `--repo` may only repeat what it holds. |
| `validate` | Positional `DATA_REPO` → global `--data-repo` → nonempty `ART_DATA_REPO` → `default_data_repo` → current directory. |
| `run shelve`, `run abandon`, `run drafts`, `run resume` | Both `--repo` and `--data-repo` are required. The original worktree and receipt must agree. |
| `run status`, `run deferred` | None. They read the active pointer of the worktree and the deferred records of the repository. |
| `ingest inspect` | None. It parses the given file and appends no event. |
| `ingest locate` | None. It reads only the explicit local `--sessions-root`, with no environment fallback, and needs no data repository, Git worktree or Run. |
| `registry`, `ingest capabilities`, `version` | None. They read what the executable embeds. |
| `init`, `new-id`, `copilot install-hooks` | None. `init` writes the user configuration, and `install-hooks` writes a hook file. |

`registry`, `version` and `ingest capabilities`, `inspect` and `locate` do not
open the user configuration.

When you start, sync or query a project, pass both global flags.

#### User configuration

A nonempty `ART_CONFIG` selects the configuration file. Otherwise `art` uses
`~/.config/art/config.json`:

```json
{
  "default_data_repo": "<local-data-repository>",
  "default_repo": "demo",
  "default_db_path": null
}
```

#### Repository keys

Keys are relative to `data/v1/repos`; `demo` and `org/demo` are both valid.
Separate components with `/`. Empty components, `.`, `..`, backslashes and
drive prefixes are invalid.

- When case variants of a key resolve to the same directory, ART uses the
  spelling of that directory. Distinct directories on a case-sensitive file
  system stay distinct.
- When a key is read whose directory is absent after a Git clone, ART accepts
  a unique match of the full key that ignores ASCII case. Several matches are
  an error.
- For writes, use the actual spelling of the directory. Another spelling can
  create a separate dataset.

Reports and index rebuilds scan the `runs/`, `prs/` and `tasks/` directories
of the selected key only. A nested key such as `org/runs` has record
directories of its own; its records and errors stay out of the reports of
`org`.

Writes, validation and reports use the existing spelling of the record
directories, also an uppercase name such as `PRS` shared with `org/PRS`. If
distinct case variants both hold records of the parent, ART reports the
conflicting sources and refuses to write. Records inside a child's own record
directories belong to that child.

#### Linked record directories

A record directory can be a symbolic link to an existing archive directory
within the data repository, for example `demo/prs` pointing to `archive/prs`.
ART checks each record against the logical path of the record directory.

- Keep archives outside `data/v1`, and give each record directory an archive
  of its own. Two archives cannot be the same directory or contain one
  another. ART compares resolved paths, so `archive/reviews/mobile` conflicts
  with `archive/reviews`, while `archive/reviews-mobile` does not.
- Dangling links and targets outside the data repository are rejected.
- The same rules apply to a linked PR number range such as `prs/0000-0999`.
  Two datasets cannot share the directory of a number range, even when their
  `prs` directories are separate.
- If `data/v1/repos` is itself a link, keep independent archives outside its
  resolved directory as well.

Before any PR write, ART looks for other links to the destination, links
inside archived `prs` directories included. This needs directory access across
the data repository, even when the write goes through an ordinary directory.
Archive writes also check which dataset owns the directory. If ownership
cannot be verified, the write fails.

Validation of the whole data repository reports conflicting paths and exits
with code `2` before it counts records. To repair a shared PR directory, check
`repo` and `pr_number` in each original JSON file, separate the targets,
restore each record to its own dataset and validate again. Reports, `run list`
and index rebuilds check only the sources of the selected key. Each read
reuses the resolved directories for that scan only.

#### Run months

A Run file is `<repo>/runs/YYYY-MM/<run_id>.jsonl`. The year is four ASCII
digits from `0001` to `9999` and the month two from `01` to `12`. ART checks
the month before it starts or updates a Run.

Validation and rebuild report the path of older records in malformed
directories such as `runs/2026/12/`. For a finished Run, confirm the month and
move the intact file to the correct directory without overwriting an existing
record. Then run `art validate` and `art sync rebuild` and check the event
counts. If a worktree still has an active pointer to the Run, follow the
[month migration steps](#migrate-an-older-run-month) before you move a file.

#### Scope of validation

`art validate` is read-only and covers the whole selected data repository.

- An unset, empty or whitespace-only `ART_DATA_REPO` is ignored. Releases
  before `v0.3.0` skip the variable during validation; to select the same data
  repository across versions, run `art --json validate <DATA_REPO>`.
- A missing directory, an unreadable directory or file, or a failed metadata
  lookup anywhere under `data/v1` stops validation with exit code `1`. ART
  reports the failing path. It tries no other directory and never reports
  success for a partial scan.
- Invalid records exit with code `2`.
- A readable directory without `data/v1` can pass with zero files. Check
  `files_checked` and `events_checked` against the expected records.

#### Paths that are not UTF-8

Validation accepts native file system paths that UTF-8 cannot represent.
`run start` checks the canonical directory stored in the pointer, so a
symbolic link with a non-UTF-8 name can resolve to a valid data repository. A
command that returns a record path in JSON checks it before it writes a record
or clears a pointer; a path that JSON cannot represent exits with code `1`.

`sync rebuild` checks the path of its cache before it opens it. To read from a
data repository whose path is not UTF-8, select a UTF-8 cache path with `--db`
or `default_db_path`. Reports and `run list` leave the cache path out of their
results and accept native cache paths on Unix. On Windows the SQLite driver
requires UTF-8, so ART rejects any other cache path before it opens the file.

#### Cache file

`report`, `run list` and `sync rebuild` project the Run, PR, task and link
files of the selected key into a SQLite cache. The cache file is `--db`, else
`default_db_path`. Without either, `report` and `run list` use memory, and
`sync rebuild` uses `<data-repo>/.cache/telemetry.db`.

Each command replaces the whole content of the cache in one transaction, so a
failed load leaves the previous content. ART creates the file when it is
absent, empties a cache of another layout version and recreates a damaged
cache of its own. It refuses any other file and leaves its bytes unchanged
([architecture section 6.8](architecture.md#68-local-state-ingest-lock-and-catalog)).
Use `--db` only for a disposable cache.

<a id="registry"></a>
### Registry discovery and checks

`art registry lookup` and `art registry check` accept any combination of
`--harness <VALUE>`, `--runtime <VALUE>` and `--model <VALUE>` with at least
one input. They use the [bundled registries](registry.md), read
no local settings and write no data. With `--json` the result holds
`registry_version` and the requested fields only. Each field reports `input`,
`valid` (whether the input is an exact ID) and `candidates`.

- **Lookup** exits with code `0` even for an unknown value. Its `match` is
  `exact`, `hint`, `alias`, `short_name`, `case_variant`, `fragment` or
  `unknown`. An exact lookup includes the ID. A fragment search ignores ASCII
  case, returns up to ten IDs and adds `refine` when more match.
- **Check** reports strict corrections only and writes its success to stdout.
  If any value fails, the JSON error on stderr holds the results of all
  requested fields. Invalid declarations and usage errors exit with code `2`; a registry
  that cannot be loaded exits with code `1`.
- **Adapters.** For a harness lookup, `harness.adapters` maps each returned ID
  to a sorted list of unique adapter names. With `--harness Codex`,
  `openai/codex/desktop` maps to `["codex"]` and `openai/codex/web` to `[]`. If
  no ID matches, the object is empty. Model results and strict checks omit the
  map. After you verify the entry point, run
  `art --json ingest capabilities --harness "$harness"` for the details.

`art registry pricelist [--model <VALUE>] [--date <YYYY-MM-DD>]` shows the
bundled public reference pricelist: `registry_version`, `pricelist_version`,
`schema_version`, `currency`, `unit`, `note` and the entries of its models,
each with the rates, `effective_date` and `checked_at`. The filters decide
which entries:

| Filters | Result |
| --- | --- |
| None | `models`: every entry of each model |
| `--date` | `models`: the entry of each model in effect on that UTC date, or `null` before its first effective date |
| `--model` | `entries`: every entry of the model |
| `--model` and `--date` | `entry`: the entry in effect on that UTC date, or `null` before the first effective date |

An invalid date or an unknown model exits with code `2`.

## 3. Worktree active Run pointer

`art run start` writes the active Run of a worktree to
`<git-dir>/art/active-run.json`. The pointer stores `run_id`, `role`,
`harness_id`, `harness_version`, `started_at_ms`, `year_month`, `repo` and
`data_repo`. A root declaration adds `declared_root_runtime` to the pointer
and start receipt. The work items of the Run are records of its file, not of the
pointer.

- **Data repository.** Start creates the directory if needed, resolves links
  and `..`, and uses the resulting canonical path for both the JSONL and the
  pointer. Changing a link or removing the original working directory cannot
  redirect the active Run. An optional `--data-repo` must still resolve to the
  saved directory.
- **Windows.** Start rejects drive-relative paths such as `C:records`. Use an
  absolute path or a relative path without a drive letter.

Follow these rules when you work with a Run:

- [Check the destination](#workflow-preflight) before starting and check the
  receipt against it afterwards. Use `art --json run status` only when the
  pointer's own destination is authorized. If a Run is active,
  verify who owns it. Resume a proven continuation, use a separate worktree
  for parallel work or [hand over control](#hand-off-a-worktree) after release. Never end an
  unrelated Run to free the pointer.
- To import into a saved Run or link a commit to it, pass the original
  `--repo`, `--data-repo`, `--run` and `--year-month`. With an explicit
  `--run`, the month defaults to the current UTC month.
- Codex CLI imports need `--execution-id`: one stable value per `exec` or
  `exec resume` output, reused whenever that output is replayed. Keep native
  session IDs private. ART publishes only digests. A replay ID and
  `--counter-start` cannot prove zero initial usage. Check
  [verified process metering](#verified-codex-process-metering) before
  importing a first turn that needs launch evidence.
- For a normal end, use `art run end --expect-run "$run" --status succeeded`
  in the original worktree with the saved ID and actual status. Check the
  receipt and pointer. An explicit end with `--run` leaves the pointer in place.

Both forms of end require one matching `run_started` in the target JSONL and
compute the elapsed time from its timestamp. Before ART writes a new terminal
event, it checks the system clock against that timestamp. If the clock is
behind, the command exits with code `1` and leaves the JSONL and the pointer
unchanged. Retry once the clock has caught up. Never edit the saved start to
work around a clock error.

An explicit end accepts event keys that a caller of the Rust API assigned,
such as `persist:start`. Clearing a worktree pointer requires the start and
end keys, timestamps and producer identity that the CLI writes.

Releases before `v0.3.0` can record zero elapsed time on an explicit end
without a matching active pointer, and give no warning. The Skill keeps
[safeguards for saved Runs](../skills/agent-run-tracker/references/reconciliation.md#recover-a-saved-run)
for these releases.

### Guard a write to the active Run

Save the `run_id` and `year_month` from the start receipt together with the
data directory and dataset. Use that ID on the first write and every retry.
The following commands assume an approved Codex CLI log and the original
worktree.

```sh
art --json run link-task --expect-run "$run" --task "$task"
art --json run link-commit --expect-run "$run" --oid "$oid"
art --json ingest codex --expect-run "$run" --file "$log" --execution-id "$execution"
art --json run end --expect-run "$run" --status succeeded
```

`--expect-run` checks the full ID under the worktree lock and keeps the
lock through the write. A matching end or deferral releases the pointer.
Links and imports leave it in place. The saved destination and month still
apply. An optional `--repo`, `--data-repo` or supported `--year-month` must
agree with the pointer. `--run` and `--expect-run` are mutually exclusive.
Omitting both still selects the current Run. A separate `run status` check
cannot reserve that Run for a later command.

The [local disposition commands](#local-drafts) always require both
destination flags. For `shelve` and `abandon`, `--expect-run` alone
previews the disposition. Only confirmation takes the write locks
and releases the pointer.

**If a receipt is lost**, first check the original JSONL and
`art --json run status`. Check `art --json run deferred` for a deferral.
If the write is present, verify its contents. For an end, check the status
and times and [clear only a matching leftover pointer](#release-a-pointer-after-the-run-ended).
If still needed, repeat the same guarded command, including the original
OID, source, bounds and execution ID as applicable. Never replace the saved
ID with the one from a later status check. If the pointer still names
the ended Run, a retry with the same status returns `already_ended: true`,
preserves the original end declaration and clears the matching pointer.

Malformed IDs in `--expect-run` return `invalid_expected_run` with exit
code 2 and `retry: "never"`. Correct the ID before trying again.
The following refusals exit with code 1 and return `retry: "verify_target"`
in JSON. They leave Run files and pointer ownership unchanged.

| Code | Recovery |
| --- | --- |
| `no_active_run` | The pointer is absent. Check the saved records for completion and retain any `interrupted_start` notice. |
| `active_run_mismatch` | Another Run owns the worktree. Leave it alone and reconcile the original Run separately. |
| `handoff_pending` | [Resume the handoff](#hand-off-a-worktree) with its original evidence and `resume_selection`. |
| `active_run_ended` | A guarded link, import or deferral found a terminal record. Verify it before cleanup. Use explicit targeting for authorized late evidence. |
| `run_status_mismatch` | The stored end disagrees with `--status`. Verify the original result before clearing the pointer. |

**Older writers.** Check the specific command's `--help`. ART 0.12.1 and
earlier lack this guard. Where supported, use the verified original
`--data-repo`, `--repo`, `--run` and `--year-month` from the outset.
After an explicit end, verify the record and use `run clear-ended "$run"`
only if the same pointer remains. For `defer` or an older command without
explicit targeting, keep exclusive control of the worktree through
verification and writing, or upgrade. Never retry an unguarded write
after losing control of the worktree.

### Git directory discovery

ART finds the Git directory of the current worktree as
`git rev-parse --is-inside-work-tree --git-dir` does. It rejects bare
repositories and Git metadata directories before any write. It finds the
layouts that `git init`, `git clone` and `git worktree add` create in process,
and asks Git itself (`src/git_dir.rs`) in these cases:

- A discovery variable such as `GIT_DIR` or `GIT_OBJECT_DIRECTORY` is set.
- The start directory passes through a symbolic link.
- The nearest `.git` is not a Git directory by Git's test.
- The repository sets `core.worktree`, sets `core.bare` to anything but
  false, or includes other configuration.
- The repository declares a format version above 1 or an extension other than
  `objectformat`. Whether the Git on `PATH` supports it is for Git to say.
- The walk would cross a file system boundary.

On Unix, the Git directory and the shared directory of a linked worktree may
have names that are not UTF-8. ART preserves the path bytes in `.git` and
`commondir` files and in Git's output. As Git does, it strips trailing CR and
LF bytes from path files and keeps spaces. The Git directory only locates the
pointer on disk. The data repository path stored in the pointer and paths
returned in JSON still have to be valid UTF-8.

### If the data branch changes during an import

Imports and commit links without `--run` require the original JSONL. After
ART has parsed the input, it takes the Run lock and checks the recorded start
against the pointer. It checks the original bytes again before it replaces the
file or reports that all events were duplicates. End and pointer cleanup also
require the original record.

If the file disappears or changes, keep the pointer. Restore the data branch
that holds the original JSONL, verify it against `art --json run status` and
[retry with the original ID](#guard-a-write-to-the-active-run). Do not create
an empty JSONL or add `--run` to bypass the check. An explicit import or
commit link can create a file. A producer ID registered before a failed
commit can be reused on retry.

Do not switch data branches while ART is writing. Git does not honor the Run
lock and can change a path between the final check and the rename.

### Startup and failure recovery

Start, end without `--run`, `defer`, `clear-ended`, confirmed [local
draft operations](#local-drafts) and writes with `--expect-run` take an exclusive
`<git-dir>/art/active-run.json.lock` before they read the pointer, and then
the Run file lock. Each linked worktree has a pointer lock of its own. Start
exits with code `1` and writes no new Run if the Git directory cannot be
resolved, the lock is held, or a pointer exists or cannot be read.

Start writes the new `run_started` record and then publishes the pointer
atomically. If publication fails, it tries to remove only that new record
while it still holds both locks. Check the diagnostic and `art run status`,
and retry only after you have fixed the cause and confirmed that the record is
gone and the worktree idle. If the removal failed, keep the reported record
for recovery.

Before repeating an interrupted command, [verify the target and the saved result](#guard-a-write-to-the-active-run).
The next command takes over a lock that the
killed process left
([architecture section 6.8](architecture.md#lock-files)). It never takes over a
lock that a process still holds, and refuses in two cases with exit code `1`:

| Code | Meaning |
| --- | --- |
| `lock_held` | Another process holds the lock. Retry when it has finished. |
| `lock_unverified` | ART cannot tell whether the holder of the lock file has exited. Check the running processes, the pointer and the JSONL. Delete the named file only after you have confirmed that no ART process is writing. |

A lock file is unverified if it comes from:

- ART 0.10.0 or earlier;
- ART on another system that reaches the same files, such as WSL;
- ART that writes the same records through
  [another data repository directory](#linked-record-directories);
- a process killed while it took a lock on a file system without hard links,
  which leaves an empty file.

A start that was killed after it wrote the Run and before it published the
pointer leaves an open Run that no pointer names. The next command that takes
the pointer lock reports it once. Start prints a note on stderr, also with
`--quiet`; with `--json`, it adds `interrupted_start` with `run_id`,
`year_month` and `jsonl_path`. A command that fails, such as an end without an
active Run, adds it to its error. ART keeps the record. Check the original
Run and its work items. If linked, it can be ended with
`art run end --run <RUN_ID> --year-month <YYYY-MM> --status cancelled`.
An unlinked start without a pointer already leaves the worktree free.
Keep the record. Only link it explicitly with `run link-task --run` if
a real work item exists. [Local drafts](#local-drafts) require an active
pointer for the original release.

If ART cannot read the record at that moment, it reports the Run all the same
and gives the reason, in JSON as `unverified`. A missing file counts as never
written only if the data repository still declares the dataset. Otherwise, as at
the empty mount point of an unmounted disk, the reason is
`data_repo_unavailable`. Whether the start wrote the record is then unknown.
Keep the ID, and check `jsonl_path` when it is readable again: the lock file
that named the Run is gone.

Never bypass a live lock or discard a damaged pointer.

Releases before `v0.3.0` do not honor the worktree lock and can replace a
pointer without warning. Do not mix them with later releases in one worktree.

### Release a pointer after the run ended

An explicit end leaves the pointer in place, and an interrupted end without
`--run` can leave a pointer after it wrote `run_ended`. In the original
worktree, check `art --json run status` and the JSONL at the saved
destination. Confirm who owns the Run and set `$run` to the original ID. For
an older pointer with a relative data repository, return to the directory used
at start.

```sh
art --json run clear-ended "$run"
art --json run status
```

Cleanup requires one matching `run_started` and one later `run_ended` in the
saved Run file, and verifies the ID, role, harness, version and start time. An
open Run, another pointer or an ambiguous record stops it. Success returns
`already_ended: true` with the saved `status`, `ended_at_ms` and
`wall_time_ms`, and leaves the JSONL unchanged. Verify that `active` is null
before you start again.

An end without `--run` and with the same status also recognizes an existing
terminal event and preserves all its fields. Use `clear-ended` for recovery:
it requires the expected ID and can never append a terminal event.

### Migrate an older Run month

If an older build started a Run with a nonstandard month, finish the Run
before you upgrade. Work in the original worktree, with the build and the data
branch that started the Run.

1. Check `art --json run status` and confirm the original Run and JSONL. When
   the work is complete, retain exclusive control of the worktree and run
   `art run end` without `--run`, with the actual status and coverage.
   Verify that `active` is null and that the file has one end event.
2. Stop all writers and move the complete JSONL into the correct `YYYY-MM`
   directory. Stop if another copy exists.
3. Upgrade ART, validate the data and check the rebuilt event count.

If you have already upgraded and moved the intact file from `YYYY/MM` to
`YYYY-MM`:

1. Verify that the old path is absent.
2. If the Run is still open, end it explicitly with the original
   `--data-repo`, `--repo` and `--run`, the corrected `--year-month` and the
   actual outcome.
3. In the original worktree, run `art run clear-ended <RUN_ID>` and check
   `art --json run status`.

Only `clear-ended` accepts the old split month in the pointer. It still checks
the original identity and the terminal event, and refuses to clear while both
files exist. It never moves files or rewrites the JSONL.

### Recover an older Windows pointer

If the pointer stores a drive-relative data repository such as `C:records`,
return to the original working directory on that drive. Verify who owns the Run
and locate the original JSONL. Set `$data` to the absolute path of the data
repository and `$run` to the saved Run ID. For a Run that already has a
terminal event, use:

```sh
art --data-repo "$data" --json run clear-ended "$run"
art --json run status
```

For an open Run that is ready to finish, pass the same absolute `--data-repo`
to `art run end --expect-run "$run"` with the actual outcome and coverage. Both
commands require that the old path resolves to the given directory and that
the original record matches the pointer. Stop if you cannot establish the
directory or if events were split across files. Never edit the pointer to
bypass a check.

## 4. Command tree

| Reference | Commands |
| --- | --- |
| [Command description](#offline-command-description) | `describe [COMMAND]...` |
| [Workflow preflight](#workflow-preflight) | `preflight` |
| [Setup and validation](#top-level-setup--validation) | `init`, `new-id`, `validate`, `version` |
| [`registry`](#registry) | `lookup`, `check`, `pricelist` |
| [`run`](#run-lifecycle-art-run) | `start`, `status`, `shelve`, `abandon`, `drafts`, `resume`, `handoff`, `backfill`, `link-task`, `link-commit`, `readiness`, `end`, `defer`, `finalize`, `deferred`, `clear-ended`, `restore`, `list` |
| [`ingest`](#log-ingestion-art-ingest) | `capabilities`, `locate`, `inspect`, `evidence`, `t3`, `codex`, `claude-code`, `claude-code-otel`, `claude-code-events`, `antigravity`, `mcode`, `zcode`, `opencode`, `copilot-otel`, `copilot-session` |
| [`copilot`](#copilot-sources) | `watch`, `install-hooks` |
| [`sync`](#synchronization-art-sync) | `pr`, `task`, `links`, `rebuild` |
| [`report`](#reporting--diagnostics-art-report) | `task`, `runs`, `links`, `breakdown`, `compare`, `summary`, `doctor` |
| [`publish`](#publication-art-publish) | `publish --via pr` or `publish --via push` |

### Workflow preflight

Run in the business worktree. Supply an existing, approved local data root,
the dataset key, one work item and the actual harness. Supply the runtime for
T3. Omit an unknown direct runtime. To check a prior receipt, append
`--expect-run "$run"` and optionally `--year-month "$month"`. The month
requires the ID. Both constrain the active pointer. Neither selects a file
or a deferred Run. Use the original storage month even after a month change.

```sh
art --json --data-repo "$data" --repo demo preflight \
  --task 'gh:example/demo#203' --harness openai/codex/desktop --runtime openai/codex
```

With `--json`, exit 0 emits one object with `ok: true` and
`preflight_schema_version: 1`, **including decisions to stop**. Read
`decision`, `reasons` (primary first) and `actions[].kind` with
`actions[].requires`. Stop automation on unknown versions, decisions or
requirements. Invalid arguments exit 2. Internal failures exit 1. Both use
the [JSON diagnostic](#json-streams-and-failures) on stderr.

| Decision | Primary reason | What to verify |
| --- | --- | --- |
| `start` | `worktree_idle` | Check tracking consent and the intended source before starting once. |
| `verify_owner` | `ownership_unverified`, `identity_unverified` or `run_without_work_item` | Reconcile the original receipt, session and assignment. Never copy the current ID as proof of ownership. |
| `resume_candidate` | `session_continuity_required` | The receipt, task, harness and declared runtime agree. Independently verify continuity and role before resuming. |
| `occupied` | `task_not_linked` or `executor_mismatch` | Leave the pointer in place. Use another worktree for independent work. |
| `review_cleanup` | `ended_pending_cleanup` | Recheck ownership and the unique matching end before `run clear-ended`. |
| `review_handoff` | `handoff_pending` | A prepared ticket has the expected shape and binding. Check the original evidence and release with `run handoff`. |
| `review_deferred` | `deferred_pending` | The worktree is idle with earlier matching receipts. Verify each original Run and source access before `run finalize`. |
| `stop` | A conflict, missing evidence or failed prerequisite | Resolve the reported issue and repeat the check. Never remove a lock or pointer to force a start. |

Review decisions describe existing work. Additional reasons such as
`pin_review_required` still need resolution. A preflight never reserves a
worktree or authorizes a write. Repeat [the ID check at write time](#guard-a-write-to-the-active-run).
Use `run readiness` for the separate question of how to end a specific Run.

#### Reading the checks

`checks` gives each check one of `passed`, `failed` (known contradiction),
`unavailable` (insufficient evidence), `not_checked` (skipped) or
`not_applicable`. A skipped object is `null`. An empty list represents a
completed query with no matches.

- `harness`, `runtime` and `capabilities` use the embedded registries and
  readers, independently of the worktree. See `registry_version`,
  `art_version` and `capabilities.sources` for the reader, adapter, runtime
  and `inspect_only` flag. A registered pair may be unsupported.
  `input_checked` is always false. Missing runtime evidence prevents a
  continuation recommendation. Use `ingest capabilities` for workflow details.
- `worktree` and `pointer_binding` come first for local state. ART compares
  the pointer with the canonical explicit root and dataset without following
  the pointer to another data root. `target_conflict` leaves config,
  declaration, pin and Run reads unchecked. A missing Git worktree,
  unreadable pointer, absent expected Run or different ID/month stops the
  check (`worktree_unavailable`, `pointer_unverified`, `no_active_run`,
  `active_run_mismatch`). The report omits private paths and foreign Run IDs.
  A matching pointer with a local draft receipt gives `stop` and
  `draft_pending` before the task check, even if a resume already wrote
  its first link. Follow [draft recovery](#local-drafts).
- `config` checks whether writers could load the config. Missing config is
  fine. `dataset` and `work_item` check the working copy of
  `data/v1/datasets.json`. `target` reports the selected key, task and
  declared repository. An empty declared dataset can pass. A missing
  declaration or key gives `dataset_undeclared`, an invalid declaration
  gives `invalid_datasets` and an unrelated task gives `work_item_elsewhere`.
- `pin` reads the locally available remote default revision of the data
  checkout. `art_pin` reports the remote, revision, local build, pinned
  release, `version_match`, `status` and `reason`. Even a true version
  match can have unconfirmed provenance. Only `matched` passes.
  `absent` (no remote or no file) is inapplicable. A standalone directory
  never inherits a parent checkout's pin. `unconfirmed` (including a
  missing object or remote HEAD), `invalid` and `mismatched` require review.
  No fetch occurs, including lazy object downloads. Freshness is unknown.
- `record` checks the whole active file against the saved opening,
  declared runtime and terminal evidence. `pointer` gives the state, bound
  ID and month, task membership and optional receipt match. Shared Runs may
  contain other tasks. A missing or damaged file yields `record_unavailable`
  or `record_unverified`. Partial task lists never select a workflow.
- `deferred` checks local receipts separately. `deferred.matches` lists
  matching IDs, months and states in this destination, including earlier
  deferrals alongside a live Run. ART never opens a deferred input log.
  Unreadable evidence (`deferred_unverified`) or a receipt for the active
  ID (`deferred_pointer_overlap`) stops selection.

ART takes no lock and writes no config, pointer, record or cache. It
rechecks the binding and evidence before recommending a workflow.
On `lock_observed` or `run_changed_during_check`, wait and check again.
Any result can become stale immediately.

### Offline command description

Give the command path as separate words, without option values. Omit the
path for the root. Without `--json`, this prints the selected help in the
display language.

```sh
art --json describe
art --json describe run
art --json describe run end
art --json describe publish
```

Description runs before configuration or repository discovery. It needs no
Git, credentials, logs, network or data directory. An unknown path exits
with code `2` and diagnostic `unknown_command`. The description reflects the
installed binary, even if a different release wrote the data.

- `schema_version: 1` versions this interface independently of `art_version`,
  the diagnostic version and the event schema. `path` and `subcommands` let
  a caller walk the command tree. Help is available separately via `--help`.
- `arguments` and `groups` come from the built clap parser. Refer to arguments
  by `id` in relationships and use `long`, `short` or the one-based `position`
  to construct a command. Check the root and intermediate levels for options
  scoped to those levels. For a `global` option, `scope` is the command path
  where the option first becomes available. It remains available on every
  descendant. For instance, `--json` has scope `[]` and can precede the
  entire command. `--pretty` and `--compact` have scope `["report"]` and
  must follow `report`. The root also accepts `--minify` for a report.
  Supply it once across the entire command. For `init`, `--repo` can precede
  the command, but the required `--data-repo` must follow it.
  Each argument describes its type, arity per occurrence
  (null maximum means unbounded), repetition, defaults and enumerated `values`.
  An empty enumeration leaves the value to the parser and domain checks.
  For multi-value arguments, `value_names` lists the roles in order when
  supplied by the parser. Each `ingest t3 --source` takes a name and a path.
  `value_delimiter` separates items within one argument. `minimum` is inclusive.
- Apply `required`, `required_unless_present`, `conflicts_with`, `requires`
  and group membership together. A required group needs at least one member,
  and `multiple: false` allows at most one. With
  `requires_policy: "transitive_except_conflicting"`, dependencies include
  transitive requirements. An explicitly supplied conflicting argument can
  excuse a missing dependency. `only_for` and `constraints` describe additional
  dispatch rules. The command still checks actual inputs, ownership and state.
- Leaves include `result.format` and a non-exhaustive map of common
  `result.fields`. Add the `fields` of **every** matching `result.variants`
  entry. For an array these are row fields. For example, the two modes of
  `copilot install-hooks` have no common fields. With `--print`, expect
  `hooks` and `version`. With `selected_by`, build the projection from the
  named argument as in [task field selection](#select-task-fields). See the
  command sections for nested and optional data. Check `result.optional_fields`
  when present. An `ingest inspect` preview can return a `selection` for a
  specific destination. Passing it to a direct importer does not by itself
  select hosted mode. A successful confirmation echoes the selection.
  `diagnostic` and `streams` describe the [process contract](#5-exit-code-contract).
- `effects.reads` and `effects.writes` list possible resources.
  `effects.network` is `none`, `read` or `read_write`. These are the maximum
  effects of running the described command. Generating the description
  never checks the repository. Apply `writes_if` and replace only the fields
  supplied by a matching `dry_run`, `plan`, `without_base`, `without_oid` or `without_db`
  override. For example, `without_db` applies when neither `--db` nor the
  configuration selects a persistent cache.
  For `ingest t3 --pages --plan`, only source inputs are read. Planning
  requires no repository and returns no Run ID or selection. Preview with
  Run IDs omits `--expect-selection` and writes no records. A publication
  preview can read the network. A real publication may update a branch, a
  pull request and auto-merge. Capabilities grant no permission to use them.
  `local_state` includes draft receipts, pending and deferred records,
  transaction locks and the local claims cache. Both `sync pr` and a non-preview `sync links`
  can create local lock files even when the operation fails. `links` names
  the per-task link records written by `sync links`.
  `sources` includes input files such as the cohort of `report compare`.
  `git` includes reading refs such as the current HEAD for `run link-commit`
  and `run handoff`.

In a partial clone, Git can fetch a missing object from a promisor remote
and store it locally. A command that permits this declares `network: read`
and lists `git_objects` in `writes`, even if a complete clone needs no
transfer. An offline caller must account for both effects.

| Command | What can trigger a Git object read |
| --- | --- |
| `sync pr` | Reading commit ranges, computing patch IDs and replaying a landing. Rewrite verification itself uses local objects only. |
| `validate --base <REV>` | Reading the baseline commit, trees and records. Plain `validate` uses `without_base` and stays offline. |
| `run start`, `report doctor` | Reading the release pin at the last fetched remote HEAD. This does not move that ref. The doctor check can write Git objects even under `without_db`. |
| `run link-commit --oid <OID>` | Resolving an explicit OID in the Run's checkout, even if the object turns out to be a non-commit. The default HEAD lookup uses `without_oid` and stays offline. |

`publish --dry-run` queries the remote refs but uses only local objects
for the comparison. Its network access is `read` and its write list is empty.

#### Applying constraints

Apply all rules whose conditions hold. Conditions in a rule are cumulative.
Presence refers to explicit arguments. Compare values after parsing, including
defaults. For example, `--interval-ms 0` requires `--once` or `--hook`.

| Key | How to apply it |
| --- | --- |
| `if_present`, `if_absent` | Test whether the caller supplied the named argument. |
| `if_any_present`, `if_none_present` | Test a list of argument IDs for any or no supplied arguments. |
| `if_files_changed: true` | For publication, apply the rule if any preview file has a status other than `unchanged`. Confirm the preview with its top-level `selection`. |
| `if_value` | Match each argument to the specified value, such as the adapter of `ingest inspect`. |
| `if_contains` | Match an item in a list. For `gap_reason`, split on commas and trim each item. |
| `forbidden_values` | Reject any listed value for the named argument. Apply the same item splitting and trimming as for `if_contains`. |
| `requires_explicit`, `requires_any` | Supply all or at least one of the listed arguments, respectively. |
| `requires_value`, `conflicts_with` | Match the required values or omit every conflicting argument, respectively. |
| `unique_values` | Supply each value of the named argument at most once. |
| `exclusive_values`, `requires_exactly_one` | Select at most one or exactly one member of the given set for each named argument. |

For example, `run defer` excludes `uncollected_tail` anywhere in the gap
list. For T3 proofs, `ingest inspect --evidence-file` accepts `codex` with
`openai/codex` or `antigravity` with `google/antigravity`. Use `ingest t3`
for T3 Claude Code activity. A T3 Codex proof also rules out `--execution-id`
and requires the default counter start. The direct Codex CLI meter uses
`--primary-source codex_cli_jsonl` or `--primary-source codex_desktop_jsonl`.
An unknown meter still returns `invalid_codex_meter` during execution.

### Top-level setup & validation

- `art init --data-repo <PATH> [--repo <NAME>] [--db <PATH>]` replaces the
  selected [user configuration](#user-configuration). `--repo` defaults to
  `laneflow`. With explicit flags, the other commands work without `init`.
- `art new-id` generates a Run ID: `run_` followed by 26 lowercase Crockford
  Base32 digits. The ULID encodes a 48-bit UTC millisecond timestamp and 80
  cryptographically random bits. A first digit above `7` would exceed 128 bits
  and is rejected.
- `art validate [DATA_REPO] [--base <REV>]` checks the records of a data
  repository. See [Validation](#validation).
- `art version` reports the version, commit and source of this build. See
  [Build origin](#build-origin).

#### Validation

`art validate` checks every JSONL and JSON record of the data repository for:

- the event schema and the syntax of Run IDs;
- the redaction rules;
- an `ingest_event_id` that is unique in the whole data repository;
- a registered harness in the `run_started` of each Run
  (`unregistered_harness`, see [registry](registry.md));
- the work items of each dataset (see [Work items](#work-items)).

`--json` reports `files_checked`, `events_checked`, `errors` and `notices`. A
notice, such as the records of a retired source, is no error.
[Scope of validation](#scope-of-validation) states which files are read and
when validation stops.

`--base <REV>` then compares the data repository with the Git commit that
`<REV>` names. This is where a data repository that receives commits enforces
the append-only rule of
[Run files](architecture.md#61-principles). Violations are listed with the
errors of the full validation and exit with code `2`:

| Code | Violation |
| --- | --- |
| `run_record_rewritten` | A Run file under `data/v1` no longer begins with the records the commit held. |
| `run_file_removed` | A Run file that the commit holds is not at its path. |
| `record_file_removed` | A PR, task or link record that the commit holds is not at its path. The content of a PR or task record may change, since `sync pr` and `sync task` rewrite records in place. |
| `link_record_rewritten` | A work item link file lost or replaced a normalized claim, decision or revocation. |
| `datasets_changed` | `data/v1/datasets.json` was added, edited or removed. It decides what the data repository accepts, so a change to it is no appended data. The same content with other line ends is unchanged. |

- Files that the commit does not hold are subject to the full validation only.
- For a task archive inside the repository, Git must still track the file at
  its original path, and the task directory must still reach that archive.
  Removing the file or detaching its entry is `record_file_removed`.
- The working tree is compared through the index, as `git diff-index` does, so
  a check before a commit sees what would be committed. A file that is on disk
  but no longer tracked counts as removed.
- The content of the commit is read as a checkout writes it
  (`git cat-file --filters`), so content filters apply to both sides.
- Line ends are compared as records are read: the CR before an LF belongs to
  no record. A file that the writer extends with LF after a CRLF checkout, or
  whose line ends Git converted, still holds its records. A changed or removed
  record fails with either line end.
- Only regular files whose names end in `.jsonl` or `.json` are compared, as
  the full validation reads only those.

`--json` adds `base`, the full object name of the commit. A revision that
names no commit, a data repository outside a Git working tree and a Git
failure are runtime errors with exit code `1`, never a pass. The CI of a data
repository passes the base commit of the pull request or merge group.

#### Build origin

`art --version` prints `art <VERSION> (<ORIGIN>)`, where the origin is one of:

| Origin | Build |
| --- | --- |
| `0fc14f4 2026-12-18` | A build of that commit, with the UTC date of its committer time |
| `88cb9ef-dirty 2026-12-19` | A build of that commit whose build inputs differ from it |
| `crates.io` | A build of the Cargo package that Cargo downloaded from crates.io |
| `registry` | A build of a Cargo package that Cargo downloaded from another registry, such as a mirror that replaces crates.io or an alternate registry |
| `package` | A build of another Cargo package, such as one that a local `cargo package` makes |
| `source unknown` | Neither a commit nor a package could be established |

`art version` prints that line followed by `key: value` lines, and
`art --json version` prints one object with the same fields:

| Field | Value |
| --- | --- |
| `version` | Version of the `agent-run-tracker` package. |
| `commit` | Full ID of the commit the build comes from, or `null`. |
| `commit_date` | UTC date (`YYYY-MM-DD`) of that commit's committer time, or `null`. |
| `dirty` | Whether a tracked build input differs from that commit, or `null`. |
| `source` | `git`, `crates_io`, `registry`, `package` or `unknown`. |
| `profile` | `release` or `debug`: the Cargo profile that the build profile inherits from, not its own name. |
| `target` | Target triple of the build. |
| `rustc` | `rustc -V` of the compiler, or `null`. |
| `registry_version` | Version of the embedded registries. |

The build script determines `source` in this order:

1. A directory that holds `Cargo.toml.orig`, which `cargo package` writes, is
   a package. Cargo unpacks and builds a downloaded package in
   `registry/src/<INDEX>/agent-run-tracker-<VERSION>` in its home, where
   `<INDEX>` names the host of the index. The source is `crates_io` for the
   index of crates.io (`index.crates.io-<HASH>`), `registry` for any other
   index, and `package` for any other package directory, such as
   `target/package/` after a local `cargo package`. Another registry may serve
   other files under the same name and version, and a mirror cannot be told
   from one.
2. Otherwise, a `Cargo.toml` that a Git working tree tracks is `git`, once the
   commit, its date and the status could all be read.
3. Anything else is `unknown`.

`commit`, `commit_date` and `dirty` are `null` unless `source` is `git`. The
build records these values itself, so copying a binary elsewhere does not
change them.

The build inputs are `build.rs`, `Cargo.toml`, `Cargo.lock`,
`rust-toolchain.toml`, `src/`, `locales/`, `registry/` and `tests/`. `dirty`
counts their staged and unstaged changes against the commit and ignores
untracked files. Other files, such as documentation, neither rebuild the
binary nor make it dirty. An incremental build records the values again after
an input, the index or the checked-out commit changes.

The values are self-reported. They tell a mistaken local build from a pinned
release, but a modified source tree can report anything. The command needs no
configuration, data repository or network, and the display language changes
neither form.

#### Pinned release

A data repository pins the release that checks it in `art-version.json` in its
top directory. The file is one JSON object with exactly these fields, each
once:

| Field | Value |
| --- | --- |
| `schema_version` | The integer `1` |
| `version` | `MAJOR.MINOR.PATCH` without leading zeros |
| `commit` | The full lowercase ID of the commit of that release |

`art report doctor` and `art run start` read the file from the default branch
of the data repository's shared remote as last fetched, `<REMOTE>/HEAD`. The
remote is `origin`, or the only remote when none is named `origin`. They never
read the working tree or guess a branch. `art publish` reads the file from its
baseline commit, once that is fixed and before it pushes anything. Each
command compares this build with the file:

| `status` | Meaning |
| --- | --- |
| `matched` | The pinned version, built from the pinned commit without changes (`source` `git`) or from the package that Cargo downloaded from crates.io (`crates_io`). |
| `mismatched` | Another version, another commit or changed build inputs: `reason` is `version`, `commit` or `dirty`. |
| `unconfirmed` | The match cannot be confirmed; `reason` is one of the values below. |
| `invalid` | The file breaks the rules; `reason` says how. |
| `absent` | Nothing to compare with: no remote (`no_remote`) or no file (`no_file`). |

| `reason` of `unconfirmed` | Cause |
| --- | --- |
| `source_unknown` | A build of unknown origin |
| `registry_unverified`, `package_unverified` | A `registry` or `package` build of the pinned version |
| `no_remote_head` | The remote has no `<REMOTE>/HEAD`; `git remote set-head <REMOTE> --auto` sets it |
| `ambiguous_remote` | There are several remotes and none is `origin` |
| `pin_unavailable` | Git cannot read the declaration or establish its absence. In a partial clone the required tree or blob may be missing locally. |

The result, `art_pin`, also holds:

| Field | Value |
| --- | --- |
| `remote` | The remote that `art report doctor` and `art run start` read |
| `revision` | The data repository commit read |
| `pinned` | `version` and `commit` of the file |
| `local` | `version`, `source`, `commit` and `dirty` of this build, as [Build origin](#build-origin) defines them |
| `install` | A command that installs the pinned release, when this build is not it |

`art report doctor` always reports `art_pin`. `art run start` and
`art publish` report it when it is `mismatched`, `unconfirmed` or `invalid`:
they add it to their JSON and, unless `--quiet`, print a note on stderr before
they write or push anything. `art publish` also keeps it in the report of a
failure after its push. The check refuses no command and never downloads or
replaces an executable.

### Run lifecycle (`art run`)

#### Run identity and clocks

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

#### Hand off a worktree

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

#### Register missed work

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

#### Start a Run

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
- Each `--task` is checked as in [Work items](#work-items) before anything is
  created. A malformed or foreign work item, or a dataset without a
  declaration, exits with code `2`.
- `--harness` must be an exact ID of the [harness registry](registry.md).
  Anything else exits with code `2` and `unregistered_harness` before any
  write. Case variants and hint targets are named as candidates, never
  accepted.
- Start reports a build that does not match the
  [pinned release](#pinned-release) before it writes the Run; `--json` adds
  `art_pin`.
- Start also reports a Run that an earlier start left without a pointer when it
  was killed; `--json` adds `interrupted_start`
  ([failure recovery](#startup-and-failure-recovery)).

#### Show the active Run

`art run status` shows the active Run of the worktree. With `--json`, `active`
holds the pointer and `task_ids` the work items that the Run file links.
`task_ids` is `null` when the file cannot be read. In an idle worktree both
fields are `null`. Check `pointer_state` before taking action. It can be
`idle`, `active`, `unverified`, `ended_pending_cleanup`, `draft_pending` or `handoff_pending`.
For the last case, keep the pointer and use `resume_selection` with the
original release file. Do not run an older writer against a prepared ticket.

For `draft_pending`, keep the pointer. Follow [local draft recovery](#local-drafts).

#### Local drafts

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
`resume`). Read the [exit contract](#5-exit-code-contract) and the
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

#### Link work items

`art run link-task --task <TASK_ID>... [--expect-run <RUN_ID> | --run <RUN_ID>] [--year-month <YYYY-MM>]`
links work items to the active Run, or to the Run that `--run` names.

- Links are only added, never removed. A work item that the Run already links
  is the same record and is skipped (`skipped_duplicates`). `task_ids` lists
  every work item of the Run afterwards.
- An ended Run takes no new work item (`work_item_after_end`, exit code `2`).

#### Link a commit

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

#### Check before the end

`art run readiness [--run <RUN_ID>] [--year-month <YYYY-MM>] [--checkpoint-source <FILE>]...` answers, without
taking a lock or writing anything, what an end of the Run may declare. It
projects the dataset in memory and leaves the configured cache alone. The exit
code is `0` whatever the answer is, so read the fields of `--json`:

| Field | Meaning |
| --- | --- |
| `state` | `open`, `deferred` or `ended`. |
| `can_end` | `art run end` can write an end with some declaration. |
| `can_declare_complete` | Nothing that ART knows contradicts `complete`. |
| `blockers` | Each `code`, whether it `prevents` the `end` or only `complete`, and whether `art run end` refuses it by default (`enforced`) or only with `--require-ready`. |
| `suggested_declaration` | A completeness and gap reason that the end accepts, `null` when the Run cannot end. |
| `needs_confirmation` | What ART cannot establish and the caller must. |
| `pending` | What the imports of this worktree left pending, with the evidence of each range. `recorded: false` means that this worktree holds no such record. It does not mean that nothing is pending. |
| `tool_gaps` | Recorded tool attempts without a resolved result, by code. |
| `end_declaration` | The saved end, which later imports never change. |
| `coverage` | What the records prove now: `measurement`, the total of tokens and the names of the metrics by state. |
| `metric_coverage` | [Each metric](#effective-coverage) of this Run on its own. |

`coverage.measurement.state` separates three cases that a token count alone
cannot:

| State | Meaning |
| --- | --- |
| `measured` | The Run holds a usage record. Genuine zero usage is `measured` with an `exact` value of `0`. |
| `covered_by_ancestor` | The Run holds none, and the subtree summary of the ancestor `run_id` states the usage of its tree. That ancestor, and every Run between, links each work item of this Run. The Run's own metrics stay unknown. |
| `unmeasured` | Nothing states the usage. It is unknown, never zero. |

| Blocker | Prevents | Enforced | Cause |
| --- | --- | --- | --- |
| `run_already_ended` | end | yes | The Run has an end. |
| `run_without_work_item` | end | yes | The Run links no work item. |
| `run_clock` | end | yes | The clock is before the start of the Run. |
| `deferred_run_needs_finalize` | complete | yes | The end is [deferred](#defer-the-end). |
| `unresolved_tools_at_end` | complete | yes | A recorded tool attempt is pending, unknown or conflicting. |
| `pending_units_at_end` | complete | yes | An imported range has pending units, or is stale or unconfirmed. |
| `unmeasured_run` | complete | no | The measurement is `unmeasured`. |
| `incomplete_usage` | complete | no | The Run is measured, and its total of tokens is not exact. |
| `coverage_gaps` | complete | no | The records show a gap, listed in `coverage.gap_reason`. |

| Confirmation | What to establish |
| --- | --- |
| `outcome_status` | How the work ended. |
| `all_work_imported` | Every file and range of the work is imported. ART sees only what was imported. |
| `pending_units_unrecorded` | The Run is measured, and this worktree recorded nothing about pending units. The source may not report them, or another worktree imported it. |
| `ancestor_summary_scope` | The summary of the ancestor includes this Run. |

An unresolved tool does not lower the precision of tokens that are proven on
their own, so the suggestion names `missing_response_records` only for missing
or unconfirmed model responses. It adds `uncollected_tail` only if the imports
of this worktree prove that tail. A tail known only from the records, such as
the prefix of a T3 turn that was still running, stays in `coverage.gap_reason`,
and the suggestion names `missing_response_records` for it. When no reader
supports the harness, declare `unsupported_harness_adapter` in place of the
suggested `missing_usage`.

A Run whose file or local records change during the check is read again, and
`run_changed_during_check` (exit code `1`, retry `wait`) reports one that does
not settle. `run_not_found` (exit code `1`, retry `verify_target`) means that
the selected dataset or month holds no such Run.

#### End a Run

```text
art run end --status <STATUS> [--completeness <LEVEL>] [--gap-reason <TEXT>]
            [--known-wait-ms <MS>] [--expect-run <RUN_ID> | --run <RUN_ID>]
            [--year-month <YYYY-MM>] [--require-ready]
            [--checkpoint-source <FILE>]...
```

- The status is `succeeded`, `failed`, `cancelled`, `aborted` or `incomplete`.
- The completeness is `complete`, `partial` or `unknown`. `complete` is the
  default, even without an import. When data is missing, give a gap reason
  without sensitive content.
- The end applies the rules of [`art run readiness`](#check-before-the-end)
  again while it holds the lock of the Run file. By default it refuses only the
  enforced blockers, as earlier releases do.
- `--require-ready` also refuses a declaration that hides a known gap:
  `complete` with any blocker, `partial` without a gap reason, and `partial`
  for an unmeasured or deferred Run without a reason that names missing usage.
  `unknown` hides nothing. The refusal is `run_not_ready` (exit code `2`,
  retry `verify_target`). Its JSON error includes the readiness report with
  `ok: false`. Nothing is written. If the dataset cannot be projected, the
  end fails with exit code `1`.
  New automation should always pass this option. When the Run already has an
  end, the option checks nothing.
- `--require-ready` does not check which Run this is. Combine it with
  [`--expect-run`](#guard-a-write-to-the-active-run), which is checked first,
  so that a retry never ends the Run of a later executor.
- A Run that links no work item cannot end (`run_without_work_item`, exit code
  `2`). Link one with `run link-task` and end again. If no work item exists,
  consider [local drafts](#local-drafts).
- `run_ended` records how the Run ended, never its usage or cost. Tokens and
  the estimated cost come from `art report task <TASK_ID>`, which adds them up
  from the records of the linked Runs each time. `report summary` gives counts
  across work items and the model distribution, not tokens or cost.

**Receipt.** With `--json`, `declaration` holds the `completeness` and
`gap_reason` as saved, including the reasons that ART added. Its `source` is
`written` for a new end and `existing` when the command only cleared the
pointer of a Run that had already ended. In that case the arguments of this
call were not recorded. `coverage` is what the records prove after the command,
with the fields of the readiness report. It is `null`, with
`coverage_error: "projection_unavailable"`, when the dataset cannot be
projected: the end stands all the same.

**Unresolved tools.** Direct Codex Desktop imports and guarded tool
attempts provide durable evidence. ART checks the Run file under lock.
For pending, unknown or conflicting results, complete the evidence or use
`--completeness partial --gap-reason unresolved_tool_results`. Otherwise
the end fails with `unresolved_tools_at_end` (exit code 2). The end receipt
groups the recorded `tool_gaps` by `pending_tool_result`, `unknown_tool_status`
and `conflicting_tool_results`. A later import can refine the current result
without changing the original end declaration. Repeat the original range in
the owning Run. A result in another Run cannot clear it.

**Pending records.** ART checks a new end against the
[pending records](#pending-records) of this worktree while it holds the lock
of the Run file, so no import commits between the check and the end. When a
file or range holds pending units, or its record is unconfirmed or stale, the
end is refused with exit code `2` (`pending_units_at_end`) and the Run stays
open. If every range is confirmed and only tools are pending, use
`--completeness partial --gap-reason pending_tool_result`. A range with
pending requests, stale evidence or no confirmation needs
`missing_response_records`. Combine simultaneous gaps in one comma-separated
`--gap-reason`. ART preserves an explicit missing-response declaration and
records a known pending tool separately. A declaration of `uncollected_tail`
must pass the checks below.

**`uncollected_tail`.** This gap reason declares that only the tail of the
session was not collected: the request that ran the import in its own session,
and any request after it until the Run ends. ART checks the declaration
against the pending records and never takes the caller's word. It refuses the
end with exit code `2` in these cases, checked in this order:

| Code | Cause |
| --- | --- |
| `uncollected_tail_not_partial` | The end is not `--completeness partial`. This is checked even outside a Git working tree. |
| `uncollected_tail_unrecorded` | This worktree recorded no import into the Run. |
| `uncollected_tail_unconfirmed` | A record is not confirmed for the current content of its file. Import those ranges again. |
| `uncollected_tail_nothing_pending` | No file or range was left with something pending. |
| `uncollected_tail_not_tail` | In some file or range, something pending is not the tail of its file. Declare `pending_tool_result` for tools alone or `missing_response_records` for missing requests. |

Only the readers of the Claude Code transcript and of the Claude Code session
events can report a tail, and the last import of each file and range counts. For
session events, the tail is the open turn. `run_ended` records the reason as
`missing_response_records,uncollected_tail`. ART adds the first reason when it
is not declared, so a release that does not know the tail still reads the Run
as missing usage.

#### Defer the end

A Run that imports its own session cannot end as `complete` while the request
that runs the import is in flight. `defer` records what is needed to close the
Run after its session stops writing, and releases the pointer, so the worktree
can start another Run.

```text
art run defer --status <STATUS> [--gap-reason <TEXT>] [--known-wait-ms <MS>]
              [--until-ms <MS>] [--expect-run <RUN_ID>]
```

- **Work items.** [Link at least one work item](#link-work-items) with
  `run start --task` or `run link-task --task`. Without one, `defer` fails
  with `run_without_work_item` and leaves the Run active.
- **Sources.** Only a Run that holds nothing but Claude Code transcript
  imports (`art ingest claude-code`) can be deferred. The transcript selects a
  range by where each unit starts, so a request that started before the cutoff
  stays in the Run when its result comes later. The OTel log selects by
  completion and is not supported.
- **Cutoff.** `--until-ms` sets the cutoff `until_ms`, by default the moment of
  deferring. The request that runs `defer` started before that moment and
  stays in the range. What the session does afterwards stays outside the Run.
- **Deferred record.** The record is
  `<git-common-dir>/art/deferred/<RUN_ID>.json`. Every worktree of the
  repository reads it, and it outlives the worktree that wrote it. It holds
  the data repository, repository key and month of the Run, the given status
  and gap reason (an empty one declares none), the cutoff, and every file and
  range of the [pending records](#pending-records) of this worktree, which
  move into it. Each range keeps its producer and source anchor. It ends at the
  cutoff, or at its own upper bound if that is earlier. The record holds local
  paths and is never published.
- **Files.** Each file must still begin with the content that its import read,
  and that content must name its session. An empty read, or file history alone,
  begins any transcript and identifies nothing. The deferral then binds the
  range to the file by its current length and SHA-256.
- **Written units.** A cutoff cannot take back what the Run holds, so it may
  not precede the start of a transcript unit already written into the Run. A
  request starts at its `api-request` record as the Run holds it, or else at
  the earliest first record of its message in the recorded files, whatever
  order they were imported in. For a unit whose start is unknown, its end or
  recorded time counts. If a unit has no time at all, an explicit `--until-ms`
  is refused.
- **Interrupted deferral.** If `defer` stopped between saving the record and
  releasing the pointer, retry with `--expect-run` and the original ID.
  It completes the deferral with the saved record and cutoff. If the
  pointer has moved, check `run deferred` for the original ID.

`--json` reports `run_id`, `path`, `deferred_at_ms`, `until_ms`, `status` and
the number of `selections`. `defer` refuses with exit code `2` and leaves the
Run active in these cases:

| Code | Cause |
| --- | --- |
| `deferred_without_imports` | The worktree recorded no import into the Run. |
| `deferred_unsupported_source` | The Run holds records of another source. |
| `run_without_work_item` | The Run links no work item. |
| `deferred_run_ended` | The Run has ended. |
| `deferred_until_before_since` | `--until-ms` precedes the start of a recorded range. |
| `deferred_until_before_written` | `--until-ms` precedes a unit already written into the Run. |
| `deferred_import_unbound` | A pending record names no producer or no content read. Import the file again. |
| `deferred_source_changed` | A file no longer begins with the content that its import read. |
| `deferred_source_unidentified` | The content read names no session. Import the file again once the session has written to it. |
| `deferred_uncollected_tail` | The gap reason is `uncollected_tail`. It does not apply, because `finalize` imports the tail. |
| `deferred_record_conflict` | The Run already has a deferred record, and the options differ from it. |

#### Finalize a deferred Run

`art run finalize --run <RUN_ID> [--allow-partial]` closes a deferred Run.
Running it states that the session has stopped writing. The command holds the
lock of the deferred record and the lock of the Run file, and takes the data
repository, repository key and month from the record. It works in these steps:

1. It reads every recorded range from its file, in place, and parses it as an
   import with `--finalize` does. A range is read only if its file still begins
   with the `source_len` bytes recorded. The file may have grown; a replaced or
   truncated file, or another file at the same path, fails that range
   (`deferred_source_changed`).
2. It decides how the Run ends. A range is clean when nothing in it is pending
   and nothing is published only because of `--finalize`, without a terminal
   record. Such units are a message without one, an unanswered request that no
   later request passed, and a tool without a result.
3. It checks that the Run holds no transcript unit that starts after the
   cutoff, where a tool counts from the start of its request, and that no file
   has changed or become unreadable since it was read.
4. It writes all ranges with their
   [coverage proofs](sources/claude_code_transcript.md#coverage-proof), and the
   end with the recorded status, in one transaction of the Run. Either all of
   it is written or nothing.

| Ranges | Result |
| --- | --- |
| All clean, no declared gap reason | The Run ends as `complete`. |
| All clean, with a declared gap reason | The Run ends as `partial` with that reason. |
| Any range not clean or failed | Nothing is written, and the Run stays open with its record (`finalize_incomplete`). |
| The same, with `--allow-partial` | The ranges that could be read are written, units without a terminal record included. The Run ends as `partial`. ART adds `missing_response_records` for missing requests or unread ranges and `missing_tool_result` for missing tool results. It keeps any explicit declaration. |

**Proofs at the cutoff.** Each proof is marked `cutoff` and names, as
`replaces_until_ms`, the upper bound that its range was imported with. The
deferred record keeps these bounds as `imported_until_ms`. When the cutoff
closes imports of one file with different upper bounds to the same range, the
range is read once and writes its proofs once for each of those bounds.

The proof of a main transcript at the cutoff states the compaction calls of
its session only from a log that still holds every call that the earlier
proofs of the Run saw in it. If the log did not hold them, import the
transcript and the log into the ended Run with `--until-ms` at the cutoff once
the log is back. That import settles the calls.

A refusal exits with code `2`:

| Code | Cause |
| --- | --- |
| `finalize_incomplete` | A range is not clean or failed, and `--allow-partial` is not given. |
| `deferred_run_outside_cutoff` | The Run holds a unit that starts after the cutoff. |
| `finalize_unstable` | A file changed or became unreadable since it was read: its session is still writing. |
| `deferred_record_missing` | The repository holds no deferred record of the Run. |
| `deferred_record_invalid` | The record is damaged or names another Run. |
| `deferred_repo_mismatch` | `--repo` is not the repository key of the record. |
| `deferred_data_repo_mismatch` | `--data-repo` resolves to another directory than that of the record. |

`deferred_run_outside_cutoff` and `finalize_unstable` write nothing and leave
the Run open, with or without `--allow-partial`.

- **Already ended.** A Run that has already ended, for example from a worktree
  of another repository, is not imported again. The command removes the record
  and succeeds with `already_ended: true`.
- **Other commands.** Only `finalize` imports into a deferred Run or ends it as
  `complete`. In a worktree of the same repository, `art ingest` into the Run
  fails with `deferred_run_import` until the Run has ended. `art run end` ends
  it only as `partial` or `unknown` (`deferred_run_needs_finalize`).
  `art run end` and `art run clear-ended` take the lock of the record and
  remove the record once the Run has ended.
- **Locks.** The lock of the record is an operating-system file lock, released
  when its holder exits. While one process holds it, a second `finalize` or an
  end of the Run fails at once. The pointer lock and the Run file lock behave as
  for [every other command](#startup-and-failure-recovery). After a crash, run
  the same command again.
- **Publication.** `finalize` never publishes. A trigger that should publish
  runs `art publish` afterwards.

`--json` reports `run_id`, `already_ended`, `status`, `completeness`,
`gap_reason`, the `events_written` and `events_skipped_duplicate` of the
transaction, and `imports`. Each import holds `adapter`, `file`, `since_ms`,
`until_ms` and either `error` or `events`, `pending_requests`,
`pending_tools`, `unterminated`, `events_written` and
`events_skipped_duplicate`. For `finalize_incomplete`,
`deferred_run_outside_cutoff` and `finalize_unstable`, the one error object
also holds `run_id` and `imports`.

#### List deferred Runs

`art run deferred` lists the deferred records of the repository. In JSON,
`deferred` holds `run_id`, `repo`, `year_month`, `deferred_at_ms`, `waited_ms`,
`status` and the number of `selections` of each record. `damaged` lists the
records that cannot be read, with `file` and `reason`.

#### Clear the pointer of an ended Run

`art run clear-ended <RUN_ID>` clears the matching pointer of a verified ended
Run in this worktree. See
[Release a pointer after the run ended](#release-a-pointer-after-the-run-ended).

#### Restore a Run

```text
art run restore --run <RUN_ID> --year-month <YYYY-MM> --task <TASK_ID>...
                --role <ROLE> --harness <ID> --harness-version <VER>
                --started-at-ms <MS> --ended-at-ms <MS> --status <STATUS>
                [--parent <RUN_ID>] [--base-oid <SHA>] [--completeness <LEVEL>]
                [--gap-reason <TEXT>] [--known-wait-ms <MS>]
```

`restore` rebuilds an ended Run under its original identity. A Run whose
records ART no longer reads then keeps, when it is collected again, the ID that
commit trailers and PR records name
([architecture section 6.7](architecture.md#67-schema-version-and-existing-data)).

- It creates the Run file and writes `run_started`, one `task_linked` record
  for each work item and `run_ended` with the given values in one transaction.
  The start and the end record their own times as `recorded_at_ms`. It reads
  and writes no worktree pointer.
- It exits with code `2` and writes nothing when `--harness` is not registered
  exactly (`unregistered_harness`), the Run file exists, a file of the same Run
  exists in another dataset or month (`run_recorded_elsewhere`), or the end
  precedes the start.
- Requests, tools and commit links follow with `art ingest ... --run` and
  `art run link-commit --run`, as for any ended Run.
- The gap reason is copied as given. Only `art run end` checks
  `uncollected_tail`, so a restored Run carries it on the word of whoever
  restores it, and Doctor reads it as recorded.

#### List Runs

`art run list [--task <TASK_ID>] [--status <STATUS>] [--db <PATH>]` lists the
Runs of the dataset from a freshly loaded [cache](#cache-file). Each row
carries the `task_ids` of the Run and `shared`, which is true when the Run
links more than one work item. `--task` selects the Runs that link that work
item.

### Resume a checkpointed collection

Use `--checkpoint FIRST LAST` on **both** the preview and confirmation
of a direct Codex Desktop import or a T3 timeline (pages v1 or timeline
v5). These are the original, authorized, inclusive boundaries. Each
batch selects a subset. Direct imports count record ordinals from zero
unless the log provides its own ordinal. T3 counts launches from one.
Choose this mode when the boundaries are known. An open-ended log alone
cannot prove the end of a task.

For example, the owner has verified records 20 through 120 on one
Desktop Run. After importing 20–80 the collector can exit. From a new
process, supply the same dataset and read the local progress before
opening any log.

```sh
art --json --repo demo --data-repo "$data" run checkpoints
art --json --repo demo --data-repo "$data" run checkpoints --run "$id"
```

The filter includes the other Runs in the same collection. Querying
takes no lock, reads no upstream log and requires no active pointer.
The result describes progress at the time of the read. Each entry
in `checkpoints` has these fields.

| Field | Meaning |
| --- | --- |
| `scope` | Adapter, opaque source identity, work items and fixed bounds |
| `confirmed` | Committed intervals with Run ID, storage month, primary `sources` and outstanding gaps. Optional `auxiliary_sources` maps launch ordinals to verified diagnostic file keys. `reassigned` lists former placeholders resolved by another Run |
| `unconfirmed` | Holes and tail of the authorized interval, including deferred writes. Check `confirmed` separately for outstanding evidence gaps |
| `deferred` | Unwritten T3 segments set aside by a later window. Each retains its original Run, month, range and input bindings. These segments confer no coverage |
| `in_flight` | Interrupted or ongoing batch. `committed` counts confirmed writes. An optional `prepared` fingerprint lets ART check whether the next segment reached its Run |
| `sources` | Local file identities and verified byte lengths and digests |
| `next` | Replay a batch, collect a missing range, resolve pending evidence or verify the sources |

After checking the original authorization, the next operator can select
76–120, overlapping the previous range. If the first batch still has a
pending tool, replay the entire affected selection to collect its late
result. Check the preview before supplying its new selection. An
unrelated append can leave the selection valid. A changed selected
prefix or a newly matched tool result needs another preview. Each
confirmation retains a fingerprint of the entire file it read for
the next continuity check. For a checkpointed Desktop import, only the
selection digest caps the log's last observed ordinal at the selected
end. The saved revision keeps the actual file position. The digest
still binds every admission, credit, pending outcome and usage revision.

```sh
art --json --repo demo --data-repo "$data" ingest inspect codex \
  --file "$log" --run "$id" --year-month "$month" \
  --from-ordinal 76 --to-ordinal 120 --checkpoint 20 120
art --json --repo demo --data-repo "$data" ingest codex \
  --file "$log" --run "$id" --year-month "$month" \
  --from-ordinal 76 --to-ordinal 120 --checkpoint 20 120 \
  --expect-selection "$selection"
```

For T3, keep the same `--checkpoint 1 60` on the previews and writes
of launches 1–35 and 31–60. Supply the fresh, bounded projection and
each segment's original Run and month. Keep separate Runs across
executor changes. The task IDs, thread and original bounds identify
the collection. Each measured launch keeps its owner. A missing header
leaves a gap, even if another task measured that ordinal. An active
Codex prefix requires a new preview once its own turn closes. A
timeline with other engines can record progress, but matched messages
alone cannot prove complete turn coverage. Other direct readers have
no checkpoint mode. Use the existing Claude transcript
[deferral](#defer-the-end) when applicable. Detect support via
`sources[].checkpoint.schema_version` in `ingest capabilities`.

Start a checkpoint on linked, open Runs. Look for
`sources[].checkpoint.ended_owner_replay` and
`sources[].checkpoint.batch_auxiliary_logs` in the capability response
before relying on either feature. If one T3 owner ends before
the collection finishes, preview its original segment again with the
same bounds, thread, tasks and owner. For a late turn, replay the
affected range within a recorded segment. An ordinary late import alone
cannot clear the private gap. Replaying can settle another owner's
readiness. It cannot change an existing end or give an ended Run a
new launch. A Code Mode wait that returned a running status counts as
a resolved poll. The script itself still needs a terminal result.

After an interruption, check that the writer has stopped. If ART reports
`partial` or `unknown`, inspect `art run checkpoints --run "$id"` and
the affected Run before writing again. Even a read-only Run file can
leave an `in_flight` intent. Check file access, preserve the journal
and [verify the failed step](#json-streams-and-failures).
Preview the batch again and review the new selection.
When `sources[].checkpoint.verified_prefix_replay` is
true, you may omit leading T3 segments if ART verifies their committed
Run prefixes. Keep every remaining segment in its original order,
including any ended owners. For example, if A covered 1–5 and B was
interrupted on 6–35, keep `--checkpoint 1 60` and replay B on 6–35.
If only launches 11–60 remain visible, 6–10 still need evidence.
An expired header preserves any previous verified result or pending
tool on its owner. The preview describes the current inputs. Use
`run checkpoints` after confirmation to inspect cumulative gaps.

If all the headers needed to replay an interrupted batch have expired,
check `sources[].checkpoint.resume_after_interruption`. With this capability,
keep the original thread, tasks and checkpoint bounds. Preview the next
legal T3 window **after the entire interrupted batch**. For example,
with `--checkpoint 1 60` and only 11–60 visible, preview 11–60 after
an interruption on 1–10. The same rules apply to `--pages` and timeline
evidence files. Existing timeline ownership and continuity checks still apply.

Review the optional `checkpoint_recovery` in the preview before confirming
with `--expect-selection`. Both arrays use inclusive `first` and `last`.

- `verified` lists segments whose writes ART can prove from the Run
  files. If all of 1–10 reached the Run, the preview can recover that
  progress without the old page. Any pending tools remain pending.
- `deferred` lists segments whose writes cannot be proven. If A wrote
  1–5 and B never wrote 6–10, confirming 11–60 leaves 6–10 in
  `unconfirmed`. Retrieve the original authorized evidence and backfill
  those positions on B, in smaller ranges if needed. Check the remaining
  gaps before declaring a complete end.

Preview alone changes nothing. A changed recovery decision requires
a fresh preview. An overlapping retry of a partially written batch
still needs its full unwritten suffix.

Keep the primary transcript for each Run. A later batch may explicitly
bind an authorized Claude compaction log or Antigravity ACP log, or
omit a diagnostic file it does not use. Preview the new selection.
Once a launch has a confirmed diagnostic file, use that same file
when revisiting the launch. Omitting it preserves the binding.
A different path or changed prefix fails verification. For an interrupted batch,
preserve the original primary and auxiliary bindings of each replayed segment.
If a verified launch has lost its header, ART retains its diagnostic
binding even though the current page can no longer supply it.

For a separately verified T3 or native Codex child, use its own
`--agent-ref child-N`, delegation evidence and reviewed selection
against the same T3 root. This import does not change the root's
checkpoint. A root import on an open checkpointed Run still requires
the checkpoint, and all measured work remains subject to readiness.

A checkpoint only covers the named local data repository and dataset.
Preserve its private `.art/` directory. An empty list in another copy
gives no evidence of completion. Confirm the identity, access and task
boundary independently. A lost checkpoint cannot be recovered from
the shared records alone. Do not broaden the range to compensate.

#### Verify sources and finish

```sh
art --json --repo demo --data-repo "$data" run readiness \
  --run "$id" --year-month "$month" --checkpoint-source "$log"
art --json --repo demo --data-repo "$data" run end \
  --run "$id" --year-month "$month" --checkpoint-source "$log" \
  --require-ready --status succeeded
```

Repeat `--checkpoint-source` once for each authorized native file in
the collection. ART checks each Run's committed prefix in the dataset.
It reads only the explicitly named native files and checks them again
after computing coverage for a complete end.
It rejects a missing checkpoint when files are supplied. Without
the files, readiness still reports the progress but cannot confirm
complete coverage. The active-pointer form accepts the same options.
Explicit `--run` preserves the pointer.

| Blocker | Recovery |
| --- | --- |
| `checkpoint_replay_required` | Check for a live writer. Re-preview the batch or its remaining T3 suffix. If the old headers have expired, preview a legal window after the entire batch and review any deferred ranges |
| `checkpoint_range_missing`, `checkpoint_pending` | Inspect missing intervals and per-segment gaps. Re-import the affected positions with adequate evidence |
| `checkpoint_sources_required`, `checkpoint_source_unreadable` | Check access and re-supply the original authorized files |
| `checkpoint_source_grew` | Re-preview the affected range. Only append-only growth may advance a prior snapshot |
| `checkpoint_source_changed`, `checkpoint_scope_changed` | Recover the verified source, owners and bounds. A replacement file or changed permission needs separate review |
| `checkpoint_run_changed` | Check every owner's Run file for lost or replaced records. Restore the original committed data before retrying |
| `checkpoint_unsupported`, `checkpoint_missing` | Verify the adapter and private data root. For an ended T3 owner, check the recorded segment. Preserve committed evidence and report any unresolved gap |
| `checkpoint_unavailable` | Preserve the Run files. Check write access and restore the matching private journal and owner index if damaged |

If the journal is unreadable, a valid owner index lets unrelated Runs
continue ordinary imports and ends. An affected Run can still declare
an explicit partial or unknown end without `--require-ready` or
`--checkpoint-source`. Ordinary pending-work checks still apply.

A new complete end on a checkpointed Run enforces readiness even
without `--require-ready`. The Desktop reader always lacks request
latency. This metric stays unknown and visible in coverage, while
verified request and tool collection can finish. Other unresolved
coverage gaps still block a complete end. Use a truthful partial
declaration when evidence cannot be recovered. Neither the query nor
replay ends a Run or publishes anything.

### Log ingestion (`art ingest`)

```sh
art --json ingest capabilities --harness minimax/minimax-code/desktop
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex
```

`capabilities` states which sources ART can read for a harness. Give the exact
registered ID of the main surface. The command is read-only and needs no
configuration, repository, installed harness, credentials or log. It reports
`art_version`, `registry_version`, `harness_id`, `supported` and `sources`.

| Harness ID | Result |
| --- | --- |
| Not registered | Exit code `2` with strict candidates |
| Registered, without a matching source | Exit code `0`, `supported: false` and empty `sources` |
| Registry cannot be loaded | Exit code `1` |

ART reads selected files and exports on demand. It runs no background
collector. Use `--runtime` to select one registered engine. An unknown
engine exits with code 2. A registered pair without a reader succeeds with
empty `sources`. A source's `runtime_id` describes a supported combination.
`version_target` names the field that receives the native version when
available. Both fields can be null. When present, `guarded_import` lists
the extra flags, scope and native range unit for a write. Check
`guarded_import.launch_versions` before using launch schema version 2.
The general preview may understand more records than this scope admits.

Each entry of `sources` describes one source:

- It names the adapter, the source format, the flags in `required_args` and the
  inclusive range selectors in `ranges`. An empty `ranges` means that the
  format has no range selector.
- `guidance` states conditional requirements, such as a session anchor.
- `version_source` names an evidence field for the indicated version when there
  is one. You can omit an unknown version at Run start; preview the same range
  with `art ingest inspect <adapter>` and check the indicated `pending_fields`.
- `locate.supported` tells whether ART can locate a session of the source. If
  it is true, `locate.root` describes the expected directory and
  `locate.required_args` lists the query flags. The `required_args` of the
  source itself describes explicit file selection. Older releases without
  `locate` require `--file`.

Check the actual export before you choose a source, and choose one Claude Code
export per session. OpenCode requires access to the local session store even
for a web or IDE surface.

#### Check a workflow offline

Start with the unfiltered JSON query above when the installed build is
unknown. Look for `workflow_schema_version: 1` and the matching
`sources[].workflows` rows. A missing declaration means **undeclared**.
ART 0.12.1 can report `supported: true` for T3 and Codex without declaring
support for copied parent history. Never infer a workflow from that flag,
the ART version, a runtime ID or an adapter name.

```sh
art ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex --workflow inherited-history
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex --workflow incremental-replay --native-version 0.179.0
art --json ingest capabilities --harness openai/codex/cli --workflow incremental-replay --native-version 0.179.0
art --json ingest capabilities --harness anthropic/claude-code/desktop --workflow defer
```

`--workflow` selects rows within each source. It leaves the list of
readers, `supported`, `guarded_import`, `timeline` and the exit codes
unchanged. Without it, JSON includes every workflow. Text output with
either new option explains the requirements and limits. Use `--native-version`
for an independently known engine version (three canonical decimal
numbers, such as `0.180.0`). For T3 also specify `--runtime` to identify
the engine. An invalid version, a missing required runtime or an unknown
workflow exits with code 2.

Match the source, `workflow`, `via` and, where present, `schema_version`.
Rows are alternatives. Never combine the evidence for one with the status
of another. For example, the second command above returns a Codex
`launch` v1 row requiring evidence and a `turn` v4 row with
`status: "unsupported"` and `native_version_match: false`.

| `status` | Decision for that row |
| --- | --- |
| `requires_evidence` | Verify independent evidence or bound local records, then check the actual input. |
| `check_input` | The direct reader can handle this case when the file contains the required records. Inspect it first. |
| `preview_only` | Only the ordinary native preview is available for this purpose. Use `ingest inspect <preview_adapter>`. It cannot authorize the proposed write. |
| `unsupported` | No matching operation, or this route rejects the supplied native version. |
| `undeclared` | The build makes no claim. Treat absent fields, an unknown schema or status, and a missing matching row the same way. |

`via` identifies a direct import, ordinary inspection, launch, turn,
timeline, process meter or deferred record (`direct`, `inspect`, `launch`,
`turn`, `timeline`, `process_meter`, `defer`). `none` has no declared route.
`schema_version` describes the corresponding private evidence or record.
`requires` and `limits` give machine-readable conditions in addition to the
source flags. `native_versions` gives a range or a comma-separated list of
exact versions. Use `native_version_match` for the comparison. It is null
when no version was supplied or the route has no version test. A mismatch
adds `native_version_mismatch` to `limits`. `first_observed` describes a
measurement and imposes no minimum.

| Workflow | What to verify |
| --- | --- |
| `native-child` | A T3 Codex child shares its parent's host thread, instance and session. Verify `native_delegation` and the single child header. A direct Desktop file can identify a thread without establishing a delegation. CLI output cannot prove a native child relationship. The process meter covers only the root thread. |
| `inherited-history` | For a [Codex child with two headers](sources/codex_desktop_jsonl.md#inherited-native-child-history), require launch v1 and `guarded_import.native_child_history`. Keep the full file and use the inclusive child boundary. Launch v3 describes a revert. |
| `host-delegation` | Query the child's runtime. Require distinct host threads and independent delegation evidence. Codex and Antigravity use a [verified launch](#import-a-verified-launch). [Delegated Claude threads](#delegated-claude-code-threads) use timeline v5 and a child Run with a registered parent. |
| `engine-switch` | Check [timeline v5](#collect-a-t3-task-across-engines) for every measured segment. Start another Run on an engine, instance or native session change, including a return. |
| `compaction` | Inspect a [direct Claude compaction file](sources/claude_code_transcript.md#compaction-calls) separately. In T3, supply the authorized file with `compactionFileIndex` on timeline v5. A Codex marker alone supplies no usage. For [CLI metering](#verified-codex-process-metering) verify a matching rollout. |
| `incremental-replay` | Reuse the original targets and verify overlapping records. Re-preview after changes. Revisit an active prefix after the turn ends. Manual replay provides no automatic checkpoint. |
| `checkpoint` | Check [local progress](#resume-a-checkpointed-collection) support independently. Use explicit bounds on both commands. A `progress_only` route cannot verify a complete end. The timeline evidence version and `sources[].checkpoint.schema_version` describe different records. |
| `defer` | The active Run must link at least one work item (`linked_work_item`) and contain only [bound direct Claude transcript imports](#defer-the-end). Another executor can finalize after the files stop growing. |

For a [direct Claude fork or continuation](sources/claude_code_transcript.md#session-and-anchor),
set `--since-ms` to the timestamp of the first prompt the new session
wrote. Check that the range excludes copies even if their `sessionId` changed.

For a [MiniMax Code fork](sources/minimax_code_session_jsonl.md#identity),
stable IDs deduplicate replays within the same Run. For a separate Run,
verify that the selected request creation times cover only its own work.
If inherited records cannot be excluded, skip the import and keep the gap.

For Codex CLI replay, match the original import method. The `direct` row
applies to the whole execution output with its original `--execution-id`.
The `process_meter` v1 row requires Codex 0.179.0. Keep the same Run,
launch and `--primary-source` and preview any changed evidence again.
Never switch to a direct import to replay metered work.

For [Codex compaction](sources/codex_desktop_jsonl.md#context-compaction),
check whether a selected marker names a response missing from the whole
file. Single-header launch v1 and revert launch v3 reject that selection.
An inherited child on launch v1, turn v4, timeline v5 and direct Desktop
imports retain a gap.

[Copilot OTel](sources/copilot_otel.md#request-mapping) counts a compaction
as an ordinary finished `chat` span. The reader cannot identify individual
compactions. Inspect reports file-wide diagnostics. Import one complete
session at a time.

For T3 turns and timelines, `encoded_launch_id` requires the exact host
identifiers. Preserve the encoding of the thread inside `runId`.
`no_delegate_root` excludes `thread:delegated-task:` threads from
independent root selection. Check `timeline.delegation` for
`own_run_with_parent` before importing a Claude delegate. A native
Claude subagent file alone has only a `preview_only` route in T3.
For Claude compactions in T3, check that `timeline.compaction_file_index`
declares `enclosed_answered_calls`. Keep any `missing_compactions` gaps.

`input_checked` is always false. This command never reads private logs,
opens a data repository, checks a pointer or starts a Run. Obtain permission
before reading a source and verify the actual selection before writing.

#### Locating a session

```sh
art --json ingest locate --harness "$harness" --source "$source" \
  --sessions-root "$root" --source-anchor "$id"
```

`locate` finds the file of one session under a directory that you name. Verify
the surface and the native ID independently, and authorize the complete
candidate search under one absolute local directory. For MiniMax Code, Codex
Desktop and Claude Code Desktop, use the
[desktop layout table and private pipeline](../skills/agent-run-tracker/references/locating.md).
The search runs only on explicit request. It never selects by recency or
infers a Run.

For Claude Code the result covers the main transcript only. Preview and import
subagent files and the separate
[compaction log](sources/claude_code_transcript.md#compaction-calls)
`<session>/subagents/model-calls/calls.jsonl.record` one by one with `--file`.
The earliest engine observed for this log is 2.1.340.

| Exit | `status` | Meaning |
| --- | --- | --- |
| 0 | `unique`, `not_found`, `ambiguous` | The layout search completed. Check `match_count` (1, 0 or more than 1 respectively) and `search_complete`. |
| 0 | `unsupported_source` | A valid reader without a locator for this surface. No search, `match_count: null`. |
| 1 | `access_failed`, `missing_log`, `search_incomplete` | A file or directory could not be read, or enumeration failed. |
| 2 | `invalid_arguments`, `invalid_source`, `unsafe_path` | Check the arguments, the declared reader and the authorization boundary. |
| 2 | `missing_manifest`, `invalid_manifest`, `insufficient_evidence`, `identity_conflict`, `mixed_session_ids`, `invalid_log` | The format or the session evidence could not be established. Check the source manually. |
| 2 | `stale_selection`, `redaction` | Discard the handoff. Check the file and the selected range again before you proceed. |

Errors go to stderr without candidate names or private diagnostic text.

**Handoff to the preview.** Only `--local` with a unique result adds
`local.file`, `local.prefix_bytes` and `local.binding`. Paths can contain
native IDs, so keep the entire result private. Pipe it to
`art --json ingest inspect <adapter> --located-stdin` and give `--harness`,
`--sessions-root`, `--source-anchor` and the appropriate range independently.
This mode conflicts with `--file`.

`inspect` repeats the search from the given directory and never opens a path
from stdin. It compares the directory, surface, format, native ID, path, file
identity and the SHA-256 binding of the complete prefix, then parses the
checked bytes. A new duplicate, a replacement, a truncation or a rewrite of
the prefix invalidates the result. The same file may grow, or finish a partial
record where the reader supports it. Retry if a concurrent write interrupts a
scan. Omit `--finalize` for a log that is still being written.

**File access.** ART opens path components relative to directory handles and
rejects traversal, symbolic links, Windows reparse points and inputs that are
not regular files. On Unix systems with search-only directory handles, the
ancestors of the authorized directory need only search permission. The
directory itself and those enumerated under it must be readable and
searchable. Supply a local file system: UNC paths and remote drives are
excluded on Windows, and common network file systems are rejected on Linux.
The backing store of a mounted file system cannot always be identified.

A query is evidence at the time of reading. It locks no writer and does not
attest to the earlier history of the file. ART keeps no index and no lasting
receipt of it, and a query imports and uploads nothing.

#### Explicit imports

Each import command reads the file of one source into `--run <RUN_ID>` or the
active Run of the worktree. The page of the source states what the command
reads, what its bounds select, and what preview and import report.

| Command | Source | Options of the source |
| --- | --- | --- |
| `codex` | [Codex CLI](sources/codex_cli_jsonl.md) | `--execution-id <ID>`, `--counter-start <STR>` |
| `codex` | [Codex Desktop](sources/codex_desktop_jsonl.md) | `--from-ordinal <N>`, `--to-ordinal <M>` |
| `claude-code` | [Claude Code session transcript](sources/claude_code_transcript.md) | `--since-ms <MS>`, `--until-ms <MS>` |
| `claude-code-otel` | [Claude Code OTel logs](sources/claude_code_otlp.md) | `--since-ms <MS>`, `--until-ms <MS>` |
| `claude-code-events` | [Claude Code session events](sources/claude_code_session_events.md), as `list_events` returns them for a cloud session | `--since-ms <MS>`, `--until-ms <MS>`; no `--finalize` |
| `antigravity` | [Antigravity transcript](sources/antigravity_transcript.md) | `--from-step <N>`, `--to-step <M>`, `--since-ms <MS>`, `--until-ms <MS>` |
| `mcode` | [MiniMax Code session log](sources/minimax_code_session_jsonl.md) | `--since-ms <MS>`, `--until-ms <MS>` |
| `zcode` | Usage tables of a [ZCode session store](sources/zcode_session_store.md) | `--since-ms <MS>`, `--until-ms <MS>`; `--source-anchor` names the session and is required |
| `opencode` | Sessions, messages and parts of an [OpenCode session store](sources/opencode_session_store.md) | `--from-seq <N>`, `--to-seq <M>`; `--source-anchor` names the session and is required |

All of them take `--file <PATH>`, `--year-month <YYYY-MM>`,
`--producer-id <ID>`, `--source-anchor <ID>` and, unless the table says
otherwise, `--finalize`. For a direct import use
[`--expect-run <RUN_ID>`](#guard-a-write-to-the-active-run) to guard the
active destination or `--run <RUN_ID>` for an explicit target. A stale
expectation stops the command before reading the native log or reserving
a producer. The [Copilot commands](#copilot-sources), T3 imports and
verified process metering still require explicit targets. The read-only
preview does not accept `--expect-run`.

`art ingest inspect <adapter> --file <PATH>` previews an import, where
`<adapter>` is the name of the import command. It checks the parsed events for
redaction violations and appends nothing. To confirm a reviewed batch, use
[a target-bound preview](#confirm-a-direct-import) and pass its `selection`
to the import as `--expect-selection`. Keep the same range and finalization
options. A one-step direct import without that option still reads the current
source and makes no comparison with a previous preview.

**Explicit host context.** With `--file`, pass `--harness` and optionally
`--runtime` to check the selected adapter and the actual detected format
against capabilities. The resulting `identity.harness_id` and
`identity.runtime_id` report declarations only. Without an engine declaration,
the runtime ID stays null. The separate `--located-stdin` handoff still
requires its original harness, sessions root and anchor.

```sh
art --json ingest inspect codex --file "$log" --harness t3tools/t3code/desktop --runtime openai/codex --from-ordinal 10 --to-ordinal 30
art --json ingest inspect antigravity --file "$transcript" --harness t3tools/t3code/desktop --runtime google/antigravity --source-anchor "$session" --from-step 3 --to-step 7
```

For T3, choose a route before importing. An unbound import into a T3
Run fails with `unverified_host_selection`. A Run can record the T3
entry point even when its runtime is unknown.

- Use [the task timeline](#collect-a-t3-task-across-engines) for Claude
  Code or a switch of root engine. A direct transcript import cannot
  assign requests to a T3 Run.
- The [guarded T3 previews](#guarded-t3-imports) above require an
  explicit Codex App Server session file or Antigravity transcript.
  An `exec --json` stream belongs to the direct Codex CLI path.

**Codex.** Both Codex sources report the `source` they identified. A nonempty
log that is unrecognized or mixed exits with code `2`. A recognized log with no
completed events can succeed. The CLI format rejects the range options and
`--finalize`. [Codex Desktop](sources/codex_desktop_jsonl.md) states the range,
baseline and pending-tool rules of its logs. For ordinary Desktop imports
check both `native_tools.pending` and `native_tools.unknown`. The selection
counts initiations, even when a replay writes zero events. Read
`outcomes.tools` in the task or Run report for accumulated results.

**Bounds.** Bounds are inclusive and select whole units, as
[Range import](sources/ranges.md) states. `--since-ms` and `--until-ms` are
Unix milliseconds. They select a request in the transcript, the OTel logs and
MiniMax Code, a turn in ZCode and the Claude Code session events, and a request
group by `PLANNER_RESPONSE.created_at_ms` in Antigravity. Every command rejects
the bounds of other sources. The Claude Code commands reject `--since-ms` after
`--until-ms` (`inverted_range`).

**Claude Code transcript.** Preview and import report `pending_requests`,
`pending_tools` and `pending_tail_only`. The last is `true` when everything
pending belongs to one request that no other request of the file follows, such
as the request that runs the import in its own session. An import also writes a
[coverage proof](sources/claude_code_transcript.md#coverage-proof) for each
session of the file and counts it in `events_written`. The same import of
content that it already proved writes none. The preview writes nothing and
counts no proof in `events`.

**Claude Code session events.** Preview and import report the same pending
fields, where the open turn of the session is the tail, and four more:
`unreconciled_turns`, `unmatched_turns`, `interrupted_turns` and
`auxiliary_totals`. The
[page of the source](sources/claude_code_session_events.md#usage) defines them.
The preview takes `--turns`, which lists turns instead of parsing them:

```sh
art --json ingest inspect claude-code-events --file "$events" --turns --since-ms "$run_started_at" --until-ms "$run_ended_at" --previous-ended-ms "$previous_run_ended_at"
```

Here the bounds are the start and the end of a Run, and both are optional.
`--previous-ended-ms` is the end of the Run before it in the same session: a
turn that had begun by then belongs to that Run and is not listed. Only
`--turns` takes it, and other sources reject `--turns`. The result holds
([Ranges](sources/claude_code_session_events.md#ranges)):

- `turns`, each with `started_at_ms`, `ended_at_ms` (null while the turn is open)
  and `refusal`;
- `since_ms` and `until_ms`, the bounds for an import of these turns;
- `read_before_id`, the cursor of the page to read next, null when the file holds
  them all.

#### Rules of every import

- **Producer.** `--producer-id` defaults to a fresh opaque
  `prod_<26-char-ulid>` per `(run_id, adapter, canonical_source_file)`. It is
  stored in `producers.json` beside `config.json`, never in the data
  repository. The producer ID is provenance only. It never enters an event
  identity or counter stream, and a replay under another producer is a
  duplicate.
- **Source anchor.** `--source-anchor` names the upstream conversation, thread
  or session when the log does not. Event identity derives from that anchor,
  published only as a digest, or from native event IDs, so importing a copy
  from another path or machine is idempotent. An anchor that contradicts the
  log fails validation.
- **Replays.** ART compares every event with `<run_id>.jsonl` by
  `ingest_event_id`. It skips an event that is already present with the same
  content (`events_skipped_duplicate`). The same key with different content
  exits with code `2` and changes nothing on disk. The comparison covers
  upstream facts only: it ignores the producer, and a record without an anchor
  matches the same record with one.
- **One Run per record.** Each record belongs to one Run in the whole data
  repository, and so does each upstream message of a per-request delta. A
  record or message that another Run of any dataset holds fails with
  `record_owned_by_other_run`.
- **One file per Run.** A write that would create a Run file while a file of
  the same Run exists in another dataset or month fails with
  `run_recorded_elsewhere`. With an explicit `--run`, check `--repo` and
  `--year-month`. Callers of the Rust library are subject to the same checks.
- **Locking.** Every write holds the ingest lock
  `<data-repo>/.art/ingest.lock`, an operating-system file lock that a crashed
  process releases. A second import waits up to 30 seconds and then fails.
  ART checks the records of other Runs against the rebuildable catalog
  `.art/catalog.sqlite`, which reparses only Run files that changed. The write
  fails when part of the data repository cannot be read. `run start` keeps its
  locks until the pointer is published or the new file withdrawn. The `.art/`
  directory ignores itself and is never published
  ([architecture section 6.8](architecture.md#68-local-state-ingest-lock-and-catalog)).
- **Schema version.** A Run file with events of an earlier `schema_version`
  fails with `unsupported_schema_version` before any write and in
  `sync rebuild`. Convert v2 records as
  [architecture section 6.7](architecture.md#67-schema-version-and-existing-data)
  describes. Collect a v1 Run again from its private log.
- **Errors.** Problems of the input (a missing or contradicting anchor, a
  missing `--execution-id`, records that cannot be parsed) exit with code `2`
  and `kind` `validation`. A file that cannot be read exits with code `1` and
  `kind` `runtime`.

#### Pending records

A Claude Code import (`claude-code`, `claude-code-otel` or `claude-code-events`)
into a Run that has not ended records what it left pending. `art run end` and
`art run defer` read these records. ART keeps them per reader, file and range in
`<git-dir>/art/pending/<RUN_ID>.json`, in the Git directory of the worktree that
ran the import. A later import of the same file and range replaces the earlier
record.

- An import into an ended Run, or outside a Git working tree, records nothing.
- Each record keeps the producer and `--source-anchor` of the import, so that
  `finalize` writes the same records. It also keeps the length and SHA-256 of
  the content read, so that `defer` can check that the file still begins with
  it.
- The records hold local paths and are never published. They are removed when
  the Run ends or `art run clear-ended` clears its pointer. `art run defer`
  moves them into the deferred record.

ART writes a record in two steps, both while the import holds the write lock of
the Run:

1. Before the commit, the import reads the file again. If the content is still
   what it parsed, ART marks the record of this selection unconfirmed under a
   new generation, with the SHA-256 of that content. If the mark cannot be
   written, the import stops before it commits.
2. After the commit, ART stores the pending counts for that generation only
   and confirms the record. If that fails, ART prints a warning and leaves the
   record unconfirmed, which `art run end` does not accept as evidence.

A record is stale when its file no longer has the content it was read at:

- An import that reads the file at another content marks the records of the
  other ranges of the file stale until each range is imported again.
- When the file changed after the import had read it, the import still writes
  its events. It then marks every record of the file that was read at other
  than the current content stale, records its own selection as stale if it has
  no record yet, and prints a notice.

An earlier read thus never replaces later evidence, and its selection is never
left out of the check: `art run end` refuses the end until the selection is
imported again.

#### Verified Codex process metering

For a direct `openai/codex/cli` Run, check for `process_meter` in
`art --json ingest capabilities --harness openai/codex/cli --runtime openai/codex`.
This path covers a complete, independently identified Codex 0.179.0
process on a root thread. It can reconcile its stdout with an exhausted
interval of native response records. It does not enable T3 to import
`exec --json`. Use the [T3 path](#guarded-t3-imports) for an App Server
launch. The [source contract](sources/codex_cli_jsonl.md#verified-processes)
explains the two counters and the supported evidence.

Choose one primary source for the whole thread before writing. Prefer
`codex_desktop_jsonl` when a complete native interval is available.
`codex_cli_jsonl` can be primary when collecting stdout first. The
secondary file stays local until the primary is registered for that
launch. Target the owning Run even when evidence arrives during a later
Run. Do not replay a separate, unguarded import against the same work.

Two Runs can both preview the same unclaimed launch. A preview reserves
no records. If another Run claims the launch first, the competing import
returns `conflicting_host_claim` and leaves its destination unchanged.
Check which Run owns the launch before collecting further evidence.

Keep the following synthetic witness outside the data repository.
Replace the identifiers with values from an independently authorized
launch observation. ART checks references and native records. It cannot
authenticate the observer or infer the process version from stdout.

```json
{
  "schema_version": 1,
  "run_id": "<run>",
  "runtime_version": "0.179.0",
  "instance_id": "<provider-instance>",
  "session_id": "<root-thread>",
  "thread_id": "<root-thread>",
  "launch_id": "<process>",
  "evidence": {
    "source": "exec",
    "execution_id": "<execution>",
    "complete": true,
    "start": {"kind": "fresh"}
  }
}
```

Use `fresh` only with proof of a zero start. With an independently
verified handoff use `{"kind":"resume","predecessor_launch_id":"<previous-process>","continuous":true,"prefix_included":true}`.
Set `prefix_included` to false only for a proven pure increment.
Use `{"kind":"unknown"}` when the origin remains unresolved.
Re-preview the same file and launch with the verified origin to fill
that gap. A different confirmed origin or a second successor fails.

For example, to preview and register stdout first, copy the opaque
`selection` from the preview into `$selection` locally.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --harness openai/codex/cli --runtime openai/codex --run "$run" \
  --primary-source codex_cli_jsonl --file "$log" --execution-id "$exec" \
  --evidence-file "$proof"
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --runtime openai/codex --run "$run" --primary-source codex_cli_jsonl \
  --file "$log" --execution-id "$exec" --evidence-file "$proof" \
  --expect-selection "$selection"
```

Add the same `--year-month` to both commands when necessary. For a
native interval, keep the same primary, Run, instance, thread and
launch. Change the file, replace `--execution-id "$exec"` with the
inclusive `--from-ordinal 1 --to-ordinal 2`, and replace only the
`evidence` object with an independent interval observation such as this one.

```json
{
  "source": "rollout",
  "from": 1,
  "to": 2,
  "exhausted": true,
  "requests": [
    {"position": 1, "response_id": "<ordinary>", "coverage": "included"},
    {"position": 2, "response_id": "<compaction>", "coverage": "remote_compaction"}
  ],
  "run_inventory": {
    "started_at_ms": 1000,
    "ended_at_ms": 2000,
    "exhausted": true,
    "response_ids": ["<ordinary>", "<compaction>"]
  }
}
```

The interval must cover all work of this launch, including compactions
and excluding auxiliary calls. `included` covers ordinary responses and
local summarization. Use `remote_compaction` only for a separately
identified call omitted from stdout. Omit `run_inventory` until a
separate upstream enumeration covers the entire closed Run, including
all agents and compactions and excluding auxiliary work. Bind it to
both actual Run timestamps. A list guessed from this file cannot prove
coverage. A later inventory can accompany the same interval on replay.

The preview returns `metering` with opaque meter and launch references,
primary source, native endpoint, observed work, observed request count,
overlap and gaps for this process. Its `run_request_coverage` describes
all observed members of the owning Run after the proposed write.
Reuse the same inputs and selection
for the write. A changed projection, file, witness or conflicting claim
requires a fresh preview. Validation errors exit 2 without appending any
part of the batch. Inspect the final Run or task report for exact counts
and coverage. Never publish the local witness, selection or private IDs.

The process meter projects an unknown model even when a rollout
contains a sampling label. A bound response can receive outcome evidence.
A provider-model receipt is outside this meter's scope and fails with
`conflicting_codex_meter`. The measured tokens stay available. No API
price can be inferred for them.

#### Guarded T3 imports

Use this path only when the installed release advertises `guarded_import`
and the data repository accepts the event generation. Use an authorized
native file and either a [T3 item](#select-a-codex-turn-from-t3) or a
[verified launch](#import-a-verified-launch). ART checks that the
references agree. It relies on the caller for the authenticity of the
host observation. Never derive a delegation from the log, model name,
file path or parent ID alone. Without independent evidence use the
ordinary preview and leave the measurements unassigned.

#### Collect a T3 task across engines

For each [T3 engine](adapters.md#hosting-a-native-engine), check
`sources[].timeline.schema_version = 5`. Use one ART Run per continuous
stretch of the same engine, provider instance and native session.
A restart or a return to an earlier engine starts another Run. A model
change within a continuing session can stay on the same Run. Keep the
same verified work items on all targets. A delegated thread needs its own
import. For Claude Code see [delegated threads](#delegated-claude-code-threads).

##### Plan from host pages

Check `sources[].timeline.pages.schema_version = 1`. Use this route for a
task or a single Codex launch. The caller verifies the host, work item,
inclusive bounds, provider drivers and permission to read each full
native file. ART checks those inputs locally. It never queries the host.

Try the synthetic [pages](../skills/agent-run-tracker/references/examples/t3-pages.json)
and [native file](../skills/agent-run-tracker/references/examples/t3-codex.jsonl)
from the portable Skill's `references` directory.

```sh
art --json ingest t3 --pages --plan --source cx examples/t3-codex.jsonl < examples/t3-pages.json
```

The result has one segment at ordinal 2 with runtime `openai/codex`.
The command needs no repository, configuration, active pointer or Run.
It reads only sources referenced by the request. It cannot create a
Run, issue a selection, append measurements or publish data.

Supply a single UTF-8 JSON object on stdin (8 MiB maximum including
any leading UTF-8 BOM). Unknown fields fail. Keep the host response
private and send only the following fields.

| Field | Contract |
| --- | --- |
| `schema_version` | Integer 1 for the page input. |
| `fromOrdinal`, `toOrdinal` | Positive inclusive task bounds within the current thread's `runCount`, at most 10,000 launches. Include gaps. For one turn use the same ordinal twice. |
| `pages` | Nonempty array with the freshest page first. Each has a `thread` and optional `recentRuns` and `items` arrays. |
| `thread` | `threadId`, `runCount`, `activeRunId` (null or omitted if idle). Use one thread throughout. An older page cannot extend the count. Refresh inconsistent snapshots. |
| `recentRuns[]` | `runId`, `ordinal`, `providerInstanceId`, `status`. The optional `model` and `executedModel` are ignored. Only the first page can establish an open launch. Older pages can supply completed, failed, interrupted or cancelled launches. |
| `items[]` | `runId`, `itemId`, `type` and, when present, `visibility`. Only local provider items with a launch ID qualify. Omit messages, commands and other content. |
| `bindings[]` | At most one per known in-range `ordinal`. Use `source` to name an authorized file and optionally `sessionId` to check an independently known native session. Withhold the source if the association is unverified. |
| `delegation` | Required for [delegated Claude Code threads](#delegated-claude-code-threads). Supply the same verified relation as in a v5 projection. |

Name each native or ACP file with a separate `--source NAME PATH`.
Names are unique and case-sensitive, with 1–64 ASCII letters, digits,
underscores or hyphens. Use one name for a file shared by several turns.
ART assigns file indexes in name order. A string in the JSON cannot
name a filesystem path. Do not combine `--pages` with `--evidence-file`
or `--file`.

- When the provider instance is named, include its verified `driverKind`
  in each binding. Use `codex`, `claudeAgent` or `antigravity`. For an
  unbound launch the planner can reuse the driver verified for that
  same instance elsewhere in this input. This only affects segmentation.
  A launch without a source stays unmeasured. With no verified driver
  for the instance, its segment has a null `runtime_id`.
- Copy all thread, launch and item IDs exactly as received, including
  percent escapes. ART checks the host's encoding of each launch ID.
- For Codex, include the exact `itemId` of a completed local item. The
  [single-turn rules](#select-a-codex-turn-from-t3) apply, including
  running prefixes. For Claude Code and Antigravity, omit `itemId`. The
  reader uses the matching local activity across pages. For Claude Code
  use `compactionLog` to name a separately authorized compaction log.
  For Antigravity use a named `acpLog` or the independently verified
  `steps` described below when needed. A planner step belongs to one
  native conversation regardless of the provider instance. The planner
  rejects duplicate claims on a step, a conflicting source on a selected
  step, or a response ID shared with another step in the transcript.
- Each page must be internally consistent. Check its active launch
  against the statuses on that page. Each local provider item's launch
  ID must belong to the page's thread and fit its `runCount`.
  Overlapping launches must agree on provider, identity and status.
  Equal provider item IDs must agree on launch assignment (including
  an absent ID), type and whether the item is local. Omitted visibility
  means local. ART checks overlaps before filtering out ineligible items
  and stale open launches. The planner sorts the selected launches
  and items, collapses duplicates and checks each binding against the
  native source. An item cannot replace a missing header. An out-of-range
  launch supplies no work.
  On failure, inspect the diagnostic `code` and, when available, the
  offending `ordinal`. Never substitute the nearest item.

Review `required_runs`, the chronological `segments` (zero-based
`index`, inclusive `from_ordinal` and `to_ordinal`, `runtime_id` and
`run_id`) and `gaps`. Each gap names an ordinal and one planning reason.
`missing_launch` and `missing_source` distinguish a lost header from a
known launch without a file. `uncollected_tail` identifies open or
interrupted Codex work. `partial_t3_turn` identifies matched subsets on
other engines. This list describes the input. It cannot establish
request completeness, token totals or tool outcomes. If all headers
are missing, the single required target must already be associated
with that thread. The planner leaves the runtime unknown.

For preview, replace `--plan` with one `--run` per segment. Pass the
same pages on stdin. For example, a task that returns to its original
Codex session after Claude Code can reuse the file named `cx`.

```sh
art --json --repo "$repo" --data-repo "$data" ingest t3 --pages \
  --run "$first" --run "$second" --run "$third" \
  --source cx "$codex" --source cc "$claude"
```

The preview uses the same v5 partition and native readers as a direct
projection. It checks the actual Run files, prior ownership, request
identities, tools and usage before returning a selection. For repairs
keep all previously measured owners. The bound preview can retain
more segments than the plan when a gap is filled. Review the resulting
`turns` and only then repeat with `--expect-selection "$selection"`.
The selection binds the normalized timeline and native evidence. Page
overlap, input order within a page and model labels do not affect it.
The planner refuses `--expect-selection`, `--run` and `--year-month`.

On confirmation, [lock conflicts](architecture.md#lock-files) keep their
`lock_held` or `lock_unverified` code without disclosing a path.
Other storage failures during append return `host_write_failed`.
Check the Run files and repeat the preview before retrying. An earlier
segment may already have been written.

##### Use an existing v5 projection

If the installed version lacks page support, use this route only with
independently verified v5 evidence. For an existing v4 projection use
[the single-turn commands](#select-a-codex-turn-from-t3). Otherwise
preserve the gap until a compatible CLI is available.

```sh
art --json --repo "$repo" --data-repo "$data" ingest t3 \
  --run "$first" --run "$second" --run "$third" \
  --file "$codex" --file "$claude" --file "$planner" --evidence-file -
```

Provide the private projection on stdin or by explicit path. This synthetic
example uses three consecutive T3 Runs. `run_id` names the first ART Run.
The T3 thread and launch identifiers are independent of ART Run IDs.

```json
{
  "schema_version": 5,
  "run_id": "<first-art-run>",
  "thread": {"threadId": "demo", "activeRunId": null, "runCount": 3},
  "fromOrdinal": 1,
  "toOrdinal": 3,
  "recentRuns": [
    {"ordinal": 1, "runId": "run:thread:demo:ordinal:1", "status": "completed", "providerInstanceId": "codex", "fileIndex": 0},
    {"ordinal": 2, "runId": "run:thread:demo:ordinal:2", "status": "completed", "providerInstanceId": "claudeAgent", "fileIndex": 1},
    {"ordinal": 3, "runId": "run:thread:demo:ordinal:3", "status": "completed", "providerInstanceId": "antigravity", "fileIndex": 2}
  ],
  "items": [
    {"runId": "run:thread:demo:ordinal:1", "type": "assistant_message", "itemId": "turn-item:provider:codex:native-item:msg_example0000000001"},
    {"runId": "run:thread:demo:ordinal:2", "type": "assistant_message", "itemId": "turn-item:provider:claudeAgent:native-item:msg_example0000000002%3Atext%3A0"},
    {"runId": "run:thread:demo:ordinal:3", "type": "dynamic_tool", "itemId": "turn-item:provider:antigravity:native-item:provider-instance%3Aantigravity%3Aag-session%3Atool%3Acall_1"}
  ]
}
```

- **Task interval.** Choose a verified, inclusive range of at most 10,000
  host ordinals for this work item. Use T3 metadata, never a model label or
  positional guess. For a named provider instance, add its verified
  `driverKind` to each launch. Keep every known launch in that interval.
  Supply `--run` in chronological segment order. A single `--year-month`
  applies to all targets, or repeat it once per target. The default is
  the current UTC month. Supply only local items from the selected Runs.
- **Identifiers.** Copy `threadId` and every `runId` unchanged. T3 encodes
  the thread inside a `runId` with `encodeURIComponent`. The thread
  `child:demo%2F1` has the launch `run:thread:child%3Ademo%252F1:ordinal:1`.
  ART compares that exact form. A missing or repeated escape fails with
  `unverified_t3_item`.
- **Missing launches.** Keep `queued`, `starting`, `preparing` and
  `rolled_back` launches without a file. They preserve a gap and add no
  requests. A rollback does not remove usage observed earlier. If an
  entire interval has no launch metadata, use empty `recentRuns` and
  `items` on one target already associated with that thread. Re-preview
  when the native logs arrive. A restarted session needs its own target.
  A missing ordinal or an unverified launch between two measured parts
  also breaks continuity. For example, if only turns 1 and 3 are known,
  give them separate targets even when both use the same Codex session.
  If turn 2 later proves to be Claude Code, replay with three targets
  in order, keeping the original targets for turns 1 and 3. If turn 2
  instead continues that same Codex session, supply the original two
  targets. The first receives turn 2 and the second retains turn 3.
  A previously measured turn keeps its evidence if its file becomes
  unavailable.
- **Files.** Reference repeatable `--file` arguments by zero-based
  `fileIndex`. A file may serve several turns. No path is read from the
  projection. Omit the index when the source or link is unavailable.
  Unverified items, contradictory evidence or unmatched files must be
  corrected before importing the selection.
- **Codex.** Select one supported completed item per measured launch using
  [the version 4 checks](#select-a-codex-turn-from-t3). The reader takes
  the root turn, a fixed prefix of the current turn or the observed
  portion of a failed, interrupted or cancelled turn.
- **Claude Code.** Supply a native main transcript. Match stream text or
  thinking blocks by message ID, non-streaming messages by block UUID,
  and tool items by the exact tool-use ID. Multiple blocks of the same
  message count once. A matching server search ID (`srvtoolu_`) can
  identify a web search block. At end of file, a terminal message with
  a nonempty `stop_reason` qualifies once the host launch has ended.
  Check `pending_requests` for unsettled messages. No child contributes
  to the parent's usage. A tool identifier links a request and proves no tool
  outcome. Only a digest of the message ID is stored. To reconcile a
  launch with `report task --members`, compare `request_set_sha256` in
  preview and confirmation. This is the lowercase SHA-256 of the sorted
  public request `record_id` values for that selection, joined with LF
  and no trailing LF. Include any selected compaction requests.
- **Claude Code compactions.** With separate permission to read the session's
  [compaction log](sources/claude_code_transcript.md#compaction-calls), pass
  it as a named `--source` and set `compactionLog` in the page binding.
  In a v5 projection use another `--file` and set `compactionFileIndex`
  on the launch. ART opens no other file. Each attributed call is a
  request of its own. It must
  name the segment that the boundary closes. The main messages immediately
  before and after that boundary must both match the launch. A summary can
  start as early as the first message in that uninterrupted sequence of
  matches, and its answer must arrive by the boundary. `compactions` counts
  these calls. `missing_compactions` counts boundaries next to a matched
  message without exactly one such call, including when no log is supplied.
  A boundary at the edge can belong to a neighboring launch and stays a gap.
- **Antigravity.** Use the native
  `brain/<conversation>/.system_generated/logs/` transcript. The ACP
  instance and session must agree with the evidence and canonical path.
  Match each tool ID to one planner call. For ACP with no shared tool
  IDs, supply the full transcript and [an authorized server log](sources/antigravity_transcript.md#steps)
  as two files. Use `acpLogIndex` for the latter when the capability
  `timeline.acp_log_index` is present. The reader matches message steps,
  the native user interval, the conversation and ordered response IDs.
  Alternatively, a separately observed launch may supply an increasing
  `steps` list such as `[{"position":3,"created_at_ms":1796351970000}]`
  on the T3 Run. Verify every pair independently and supply a local
  session item. A message step that resolves to a planner must belong
  to the same user input as the selection on all three paths. It cannot
  select an extra request. A missing message mapping leaves a verified
  tool or explicit step usable. An ACP turn number alone cannot identify
  a planner step. ART rechecks steps already measured for this launch
  when they appear in a fuller transcript. A duplicate response ID on
  an unselected step can invalidate the selection.

Review `turns` with the ART Run, ordinal, runtime, measured request
count and observed token fields. Missing launch metadata leaves the
turn's `run_id` null. For Codex, check `codex_turn`, `native_tools`,
`sampling` and `gap_reasons` before writing. The preview checks existing
Desktop usage claims as well. A null amount is unknown. `turn` means
the native Codex turn closed. Compactions or missing fields can still
prevent exact accounting. `partial` includes running prefixes and matched
Claude or Antigravity requests. `missing` has no selected requests.
Inspect the individual files and re-run the same command with the same
projection and `--expect-selection "$selection"` to write. The CLI
checks all targets and existing cross-Run delegations before writing.
Two snapshots of the same Codex thread must agree on shared records
within a Run and across Runs. A matching shorter prefix is valid.
A different response ID, a changed amount or a newly filled field on
an earlier response requires reconciling the source snapshots before
writing. Verified revert histories use separate branch identities.
ART rechecks each segment under its write lock.
Each ART Run file commits separately. If interrupted, re-preview
the full interval and replay it. Stored requests remain deduplicated.

Use `report task` to see the task's observed lower bounds, `report runs
"$task" --run "$run"` with `--json` to read `runs[].t3_turns`, and
`report breakdown "$task" --by runtime` to compare engines. A missing
ordinal or an unmeasured launch leaves `missing_t3_turn`. A later
measurement can fill it. Collect [long threads in overlapping intervals](../skills/agent-run-tracker/references/ingestion.md#long-t3-threads)
while the host still knows each launch. A measured launch for a different
task can explain a gap between separate intervals. It cannot satisfy a
turn explicitly included in this task or contribute its usage.
`partial_t3_turn` preserves uncertainty about
unmatched requests. An isolated import has no knowledge of turns
outside its declared interval. Record task boundaries explicitly, including
any missing tail. See the [portable collection procedure](../skills/agent-run-tracker/references/ingestion.md#collect-a-t3-task-across-engines).

##### Delegated Claude Code threads

Give a delegated Claude Code thread its own ART Run, registered with
`run start --parent` and its actual role, such as `review`. Import its
launches with a projection of the delegated thread and add the independently
observed relation at the top level:

```json
"delegation": {
  "delegationId": "delegation-A",
  "parentThreadId": "demo",
  "childThreadId": "thread:delegated-task:command%3Aexample"
}
```

Use the delegation receipt's `taskId` as `delegationId`. Check its
`childThreadId` against `thread.threadId` and the issuing thread against
the child's `parentThreadId`. The requests stay on the child
Run with their actual engine and never join the thread of the parent. ART
stores digests of the relation. The T3 parent Run must already be registered
in the same dataset. All children must agree on its thread, and its first
hosted request must identify that thread even when it arrives later.
A missing parent fails with `missing_member_endpoint` and a mismatch with
`invalid_member_endpoint`. Publish the parent first or include both Runs
in the [same publication](#publication-art-publish).

T3 reserves the `thread:delegated-task:` prefix across engines. Neither a
version 4 single turn nor a version 5 timeline can select such a thread
as an independent root. Missing delegation evidence fails with
`invalid_delegation`. Keep the gap until the relation can be verified.
Never derive the relation from the ID, a model or matching amounts.
Only the Claude Code timeline accepts the object above. For a Codex or
Antigravity delegate use a [verified launch](#import-a-verified-launch).

#### Select a Codex turn from T3

For new host metadata, [plan from host pages](#plan-from-host-pages)
with a one-ordinal interval. The following checks also apply to the
existing v4 input.

Check `guarded_import.turn_evidence`. Version 4 supports a root turn
from a numbered Codex session. The reference runtime is 0.180.0.
The reader also accepts stable three-part 0.x versions in
`compatible_numbered_records` if the same native checks pass. This
does not extend sampling, history or Code Mode support.
It uses the same preview and
write commands as other guarded imports. ART needs two inputs that
are independent of each other.

1. From the T3 `t3_thread_read` tool, take the thread, the intended
   `recentRuns` entry and a local, completed item in `items` with that
   exact `runId`. Use `view: "messages"` for an assistant message or
   `view: "activity"` for a command or dynamic tool. The T3 Run is
   one host attempt. Select it by its work item and verified ID.
2. From the authorized Codex session, supply the original native file.
   The reader matches the T3 item's native ID and kind to exactly one
   `item_completed` in the native thread. The event identifies its
   `turn_id`. ART obtains the ordinal bounds, positions and response IDs
   from that turn. It never uses message text, timing or a directory name
   to assign work.

Project only the following fields. This example is synthetic.
`run_id` is the target ART Run returned by `art run start`.
The two `runId` fields and `providerInstanceId` come directly from T3.
Preserve `item.visibility` if present. Only local items qualify.

```json
{
  "schema_version": 4,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "thread": {"threadId": "host-A", "activeRunId": null},
  "run": {
    "runId": "run:thread:host-A:ordinal:7",
    "ordinal": 7,
    "providerInstanceId": "provider-A",
    "status": "completed"
  },
  "item": {
    "runId": "run:thread:host-A:ordinal:7",
    "type": "assistant_message",
    "itemId": "turn-item:provider:codex:native-item:msg_example0000000007"
  }
}
```

Store the projection privately or send the same UTF-8 JSON twice
with `--evidence-file -` (version 4 only, up to 8192 bytes on stdin).
In the example below `$proof` names the private projection, and `$run`
matches its ART Run. Include `--year-month` for an earlier month.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --run "$run" --harness t3tools/t3code/desktop --runtime openai/codex \
  --file "$log" --evidence-file - < "$proof"
# Review the preview and use its selection only for this approved import.
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --run "$run" --runtime openai/codex --file "$log" \
  --evidence-file - --expect-selection "$selection" < "$proof"
```

Check `binding.basis = "t3_native_item_and_turn"`, the inclusive
`binding.codex_turn` bounds, `binding.observed_usage`, tool outcomes,
gaps and redaction. The observed fields cover only this selection.
Cache and reasoning tokens are subsets. Never add a preview or a
replayed receipt to a previous total. Use the task report after import.

For `completed`, ART selects `task_started` through `task_complete`,
including any response after the matched message. For `running`,
`thread.activeRunId` must match. The upper bound is the completed item
itself. Select an item after at least one usage record. The preview
reports `active_prefix: true`. A prefix cannot use `--finalize`.
After completion, refresh the T3 projection, preview the same host Run
and write with the new selection. The matching closed turn settles
`uncollected_tail`. Each missing remote compaction response remains a
separate usage gap until its response is measured. Replaying existing
requests adds no tokens.

For `failed`, `cancelled` or `interrupted`, the reader can retain usage
through a matching `turn_aborted` or `task_complete`. Without either, it
requires a contiguous prefix of the same root turn through the last
record. A completed local item and a usage row are still required.
The report leaves the tail open. A failure cannot certify completeness.

If an older Codex turn lost its terminal event, keep the full log.
The single-turn and timeline readers can select a later turn after a
[separate root closes](sources/codex_desktop_jsonl.md#earlier-disconnects).
If the immediately preceding turn is still open or the interrupted turn
resumes, keep the gap. The selected turn cannot establish its own
starting boundary in either case.

A second host Run can contribute a different turn to the same task.
Check the task boundary for each one. Never use this procedure to
split a turn, to attribute a child or to reconstruct a failed,
cancelled or reverted turn. If the evidence does not qualify, keep
the gap or use a separately verified launch below.

#### Import a verified launch

In the following synthetic example, replace the values with independently
verified observations. Keep this local `--evidence-file` outside the data
repository. Unknown fields, private text fields or supplied usage are
rejected. The launch record grants no permission to read a log.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "harness_id": "t3tools/t3code/desktop",
  "runtime_id": "openai/codex",
  "instance_id": "provider-A",
  "agent_ref": "root",
  "host_thread_id": "host-A",
  "session_id": "session-A",
  "thread_id": "session-A",
  "from": 1,
  "to": 1,
  "requests": [{"position": 1, "response_id": "response-A"}]
}
```

- `from` and `to` are inclusive. Use an explicit Run, dataset and
  data repository for both commands. Supply the same `--year-month` on
  both when the Run is outside the current UTC month.
- Codex requires a numbered log, a matching session header, a native
  thread and an identified response at each selected request ordinal.
  Use the same native session and thread for a root. For a direct native
  child use its own thread, the common host thread and root session, and
  `native_delegation` with `delegation_id`, `parent_thread_id` and
  `child_thread_id`. The header must corroborate the native parent.
  If the child inherited a copy of the parent's history, check for
  `guarded_import.native_child_history`. Keep both headers in the
  [original file](sources/codex_desktop_jsonl.md#inherited-native-child-history).
  Use version 1 and pass the same `--agent-ref child-1` on both commands
  for that child. Set `from` and `--from-ordinal` no earlier than the
  child's inclusive `subagent_history_start_ordinal`. List only its
  selected responses, using their original positions. Check
  `binding.members`, `binding.observed_usage`, `binding.native_tools`
  and the `codex_child_history` entry in `binding.outcome_observations`.
- For Antigravity set `runtime_id` to `google/antigravity`, omit
  `thread_id`, and use the verified conversation ID for `session_id`.
  Identify each planner response by `position` (step) and `created_at_ms`
  (Unix milliseconds), omitting `response_id`. Version 1 requires an
  explicit terminal status. Version 2 supports [pending tools and
  outcomes](#request-outcomes-and-retries). In either version, a supplied
  `source` must be `MODEL`. A transcript
  copy needs the same verified `--source-anchor` in both commands.
- When the launch proves a disjoint native range and the two distinct
  host threads but delegation is still unproven, supply
  `--agent-ref unassigned`, `agent_ref: "unassigned"`, `host_thread_id`
  and `root_host_thread_id`. Omit both delegation objects. Only the engine
  is resolved. Without the independent launch or disjointness proof
  stop at inspection.
- For a T3 delegation to either engine set `agent_ref` to `child-1`
  or another positive decimal child number, use the child's host thread
  and include `delegation` with `delegation_id`, `parent_host_thread_id`
  and `child_host_thread_id`. Use exactly one kind of delegation for a
  child and pass the same `--agent-ref` twice. A host child may use a
  different engine or instance. A native child must share the root engine,
  instance and native session.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --run "$run" --harness t3tools/t3code/desktop --runtime openai/codex \
  --file "$log" --from-ordinal 1 --to-ordinal 1 --evidence-file "$proof"
# Check binding, range, redaction and request coverage. Keep selection local.
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --run "$run" --runtime openai/codex --file "$log" --from-ordinal 1 --to-ordinal 1 \
  --evidence-file "$proof" --expect-selection "$selection"
```

For example, an Antigravity child launched by the same host could have
this separate observation. Check the delegation independently and keep
the launch records separate even when the two engines run concurrently.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "harness_id": "t3tools/t3code/desktop",
  "runtime_id": "google/antigravity",
  "instance_id": "provider-B",
  "agent_ref": "child-1",
  "host_thread_id": "host-B",
  "session_id": "transcript-B",
  "delegation": {
    "delegation_id": "delegation-A",
    "parent_host_thread_id": "host-A",
    "child_host_thread_id": "host-B"
  },
  "from": 3,
  "to": 3,
  "requests": [{"position": 3, "created_at_ms": 1796351970000}]
}
```

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect antigravity \
  --run "$run" --harness t3tools/t3code/desktop --runtime google/antigravity \
  --file "$transcript" --source-anchor "$session" --from-step 3 --to-step 3 \
  --agent-ref child-1 --evidence-file "$child_proof"
# Use this child's freshly reviewed selection.
art --json --repo "$repo" --data-repo "$data" ingest antigravity \
  --run "$run" --runtime google/antigravity --file "$transcript" \
  --source-anchor "$session" --from-step 3 --to-step 3 --agent-ref child-1 \
  --evidence-file "$child_proof" --expect-selection "$child_selection"
```

The guarded preview reads the target Run and checks published claims
across the data repository without writing a cache. Verify `binding`
and the local `selection`. The selection binds the Run start, root
declaration, task links, range, private proof, native prefix and admitted
facts. Import rechecks the selection and competing meters under the
ingest lock. A changed selection or a conflict exits 2 without appending
any member. An unreadable input exits 1. A compatible tail after the upper
bound can grow. Replaying a committed batch adds zero rows.

Version 1 admits ordered requests. Antigravity needs version 2 to include
tools. For Codex versions 1, 3 and 4, check that `guarded_import.native_tools`
is `scoped_attempts`. Keep the whole range, including tool initiations,
in both commands. The ordered `requests` list names only responses.
Version 4 derives that list. At least one verified request is required.
For calls that may also appear in Desktop snapshots, check that
`guarded_import.desktop_call` is `codex-desktop-tools-1`. The writer
can then compare an identified call across sources even if it moves.
Within a provider instance, session and thread the digest must identify
one native attempt. A new locator can corroborate an older attempt
without changing that assignment.

Review `binding.native_tools` in the preview and write receipt.
The counts for `pending`, `unknown`, `confirmed`, `conflicts` and
`nonterminal_polls` (omitted when zero) sum to `attempts`. The preview's `tools` includes these attempts.
They add no requests or usage. Look in `binding.outcome_observations`
for the individual observations. Check the Run report for the result
after joining other evidence. In a growing log, a missing output stays
pending. A supported Code Mode result can identify script completion,
failure, termination or a wait that returned a running cell. Without
that evidence or a structured result, an output stays unknown. The
direct reader's pending count can therefore differ. Re-preview the original range
for late results and pass the new selection. If a result is unresolved
when closing, use `--completeness partial --gap-reason unresolved_tool_results`.
See [Codex tool joins](sources/codex_desktop_jsonl.md#guarded-tool-joins).

A usage summary, marked rollback, fork, missing baseline, missing member,
ambiguous revision or unverified delegation must stay in preview. The
private request list does not prove completeness. No independent child
Run is linked by these flags. The binding establishes execution and
measured usage only. In particular, a Codex usage record and its adapter
status do not prove a successful response, delivery or acceptance.

For a verified Codex revert, first query `ingest capabilities`. Require
`3` in `guarded_import.launch_versions` and the native version in
`guarded_import.history_versions` (0.179.0 or 0.180.0). Set the private
launch `schema_version` to `3` and add the following `history` object
alongside the existing native thread and response identifiers.

```json
{
  "rollout_id": "log-after-revert",
  "base": {
    "thread_id": "previous-log",
    "end_ordinal_exclusive": 2,
    "end_byte_offset": 120
  }
}
```

Use the exact predecessor position reported by the source. The new
log starts with `session_meta` at ordinal 2 in this example. Select only
later response ordinals, such as 3 through 3. Check `binding.history`
against the [source rules](sources/codex_desktop_jsonl.md#reverted-threads).
Leave a gap if the new log cannot be identified. Keep the original
log separate. This operation never opens its predecessor.

#### Evidence rejection codes

Guarded launch checks, process metering and `ingest evidence` return exit
2 for invalid evidence. With `--json`, read `code` alongside `ok: false`
and `kind: "validation"`. The human-readable CLI gives the same code with
a localized hint. Neither response echoes the private value or parser
diagnostic. Other commands and earlier argument checks keep their own
error formats. Unreadable files still exit 1.

| Code | What to check |
| --- | --- |
| `invalid_evidence_format`, `unsupported_evidence_version` | Verify the schema, field types and allowed fields for the selected source. |
| `evidence_run_mismatch`, `evidence_harness_mismatch`, `evidence_runtime_mismatch` | Match the target Run, host and engine independently. |
| `evidence_agent_mismatch`, `invalid_delegation` | Verify the subject and both endpoints of a delegation. Use a verified launch for Codex or Antigravity delegates. A delegated Claude Code thread needs timeline `delegation` and a Run registered with `--parent`. |
| `evidence_session_mismatch`, `evidence_thread_mismatch` | Match the native session and thread separately. |
| `evidence_range_mismatch`, `evidence_request_count_mismatch` | Verify inclusive bounds and the complete ordered request list for those bounds. |
| `evidence_position_mismatch`, `evidence_response_mismatch` | Compare each ordinal or step and each response ID with the independent record. |
| `unverified_t3_item` | Copy the T3 identifiers unchanged. Check the T3 thread, launch, provider instance and native item identities. Exclude inherited items. Supply one completed anchor per measured Codex turn. |
| `t3_segment_mismatch` | Supply one distinct ART Run for each verified segment, in order. Check engine, provider instance, native session, missing ordinals, unverified launches and repeated year and month arguments. |
| `invalid_t3_timeline` | Verify the interval, launch identity and owner of every referenced request. Do not reuse an ordinal for another launch or move a request to a different turn. |
| `unverified_codex_turn`, `invalid_codex_turn` | Check the root turn, lifecycle, active prefix and previous assignments. Never reuse a host Run for a different turn. |
| `unsupported_hosted_tools` | Check for missing or ambiguous native call IDs and unsupported tool kinds. Preserve the original range. |
| `invalid_native_history`, `invalid_usage_revision` | Verify the history boundary or the predecessor of a usage correction. |
| `conflicting_history` | Check the original child boundary, copied responses and parent usage against previous imports. |
| `conflicting_host_claim`, `missing_primary_source` | Check the owning Run and primary meter before writing. |
| `invalid_stored_evidence` | Run `art validate` and check the stored Run and its evidence before continuing. |
| `stale_selection`, `stale_member_binding` | Review the current selection or predecessor and preview again. |

A shared record or Run rule can supply its own code, such as
`missing_hosted_member`, `invalid_inventory_scope` or `retry_cycle`.
A failed check does not authorize changing the evidence. If a relationship
cannot be verified, retain the gap.

#### Independent request evidence

Use `art ingest evidence` with one authorized local export
for an existing T3 Run. A verified Codex CLI process meter also supports
outcomes on its bound thread and native requests. Keep the export outside
the data repository. Specify the dataset, data repository and Run.
For a different UTC month add the same `--year-month YYYY-MM` to both
commands.

```sh
art --json --repo "$repo" --data-repo "$data" ingest evidence \
  --run "$run" --evidence-file "$export"
# Review the observation, projected_run and local selection before appending.
art --json --repo "$repo" --data-repo "$data" ingest evidence \
  --run "$run" --evidence-file "$export" --expect-selection "$selection"
```

The first command is read-only. `projected_run` predicts the Run's
membership, outcomes, routing differences, provider conflicts and disputed usage
fields after the proposed observation. It excludes other Runs and any
allocation across work items. The writer checks the export, destination
and held records again under the ingest lock. A changed selection needs a
new preview. Replaying the same observation preserves the first registration
time. Keep the selection token local.

**Complete inventory.** This synthetic example continues the two launch
examples above. The source must independently enumerate the entire closed
Run across all agents and compactions, excluding auxiliary calls such as
title generation. Verify the provenance, scope and exhaustion upstream.
ART cannot authenticate the supplier or extract a complete list from T3.
Never copy the selected usage rows into an inventory. Without such a source,
leave the exact count unknown.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "observation": {
    "source": "upstream_run_inventory",
    "inventory_id": "ledger-1",
    "root_host_thread_id": "host-A",
    "started_at_ms": 1796351900000,
    "ended_at_ms": 1796352000000,
    "scope": "all_agents_and_compactions_without_auxiliary",
    "total_requests": 2,
    "exhausted": true,
    "entries": [
      {"runtime_id":"openai/codex","instance_id":"provider-A",
       "session_id":"session-A","thread_id":"session-A","response_id":"response-A"},
      {"runtime_id":"google/antigravity","instance_id":"provider-B",
       "session_id":"transcript-B","step_index":3}
    ]
  }
}
```

Supply exact Run start and end times. The root must agree with other
evidence. Entries must be unique and match `total_requests`. The list
can arrive before the native records. It never creates a request or usage.
Only matching sets prove the exact count. An explicit empty inventory
proves zero until a new request contradicts it. Incompatible inventories
retain a conflict. A matching count alone cannot close the gap.

For a verified upstream correction, give the new complete inventory
its own `inventory_id` and add `"supersedes": "previous-inventory-id"`
to the observation. The previous inventory must already cover that Run.
Independent lists remain active. Never edit a list in place, infer a
revision from its timestamp, or silently select the list that matches.

**Response receipt.** Use only the allowlisted fields below from an
independently obtained [OpenAI response object](https://developers.openai.com/api/reference/resources/responses/methods/retrieve).
Do not supply a full API response. Verify the provider instance and native
session and thread from the associated execution. The receipt must match
an existing bound Codex response on all four identifiers. A missing member
must be imported first. Antigravity has a separate [model-only
receipt](#work-results-and-handoffs).

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "observation": {
    "source": "openai_responses",
    "instance_id": "provider-A",
    "session_id": "session-A",
    "thread_id": "session-A",
    "response": {
      "object": "response",
      "id": "response-A",
      "model": "gpt-6.2-astra",
      "usage": {
        "input_tokens": 300, "output_tokens": 100, "total_tokens": 400,
        "input_tokens_details": {"cached_tokens": 80},
        "output_tokens_details": {"reasoning_tokens": 20}
      }
    }
  }
}
```

Include a status, a model or at least one usage field. Omit unavailable fields.
An optional total requires both input and output and must equal their
sum. A repeated value counts once. Explicit zero is evidence. Conflicts
withdraw only affected exact values and their dependents. A receipt
cannot change the number of requests or justify a second meter.

For bound requests, `model_evidence` in task, runs, breakdown, compare
and doctor reports groups the same calls separately by `configured`,
`requested` and `provider_reported`. Never add the three views together.
The [Codex reader](sources/codex_desktop_jsonl.md) identifies the first
two layers on versions 0.179.0 and 0.180.0. Check
`guarded_import.sampling_versions`. `binding.sampling` in a guarded preview
shows registered names only. A difference between the requested and
reported names after canonicalization counts toward `routing_differences`.
The provider report cannot establish internal service routing. A missing
or conflicting report keeps the model cost group unassigned and blocks
reference pricing for that call. Check `usage_conflicts` by field.
The original request labels remain available in `effort_distribution`,
`observed` and `plan_deviation`. Compare older cutoffs with frozen files.

#### Request outcomes and retries

For a guarded Antigravity launch with tools or missing status, use the
same launch fields as above with `schema_version` set to `2`. The version
belongs to the private launch file. Select the planner's step even if the
matching results arrive after the upper bound. Review
`binding.outcome_observations`. Set `ordered_tool_results` to `true` only
when the source guarantees that consecutive anonymous results form an
ordered prefix of the calls. See [the pairing rules](sources/antigravity_transcript.md#guarded-planner-outcomes).
Repeat preview and import with `--finalize` after checking the source
has stopped. Later terminal evidence still belongs to the original Run.

For later native usage on the same version 2 step, repeat the guarded
preview with the updated transcript. Inspect `binding.usage_observations`.
An independent reading requires no extra fields. When the source
explicitly corrects an earlier reading, the matching entry in `requests`
can include `"usage_revision": {"sequence":1,"replaces":"native"}` for
the original, or `"usage_revision": {"sequence":2,"replaces":{"observation":"ID"}}`
for the opaque `id` of a prior usage observation. Use the source sequence
and include every formerly disclosed counter in the native reading.
Without upstream revision evidence leave conflicts visible. Never
put counters in the launch file.

If an observed attempt still has no confirmed terminal, first seek a
matching result. To close with that gap use
`art run end --expect-run "$run" --status succeeded --completeness partial --gap-reason unresolved_tool_results`
when the work succeeded. Choose the actual work status. Include separate
reasons for missing model responses. An unresolved tool can later be
confirmed by importing into its original Run, even after handoff. Inspect
`runs[].end_declaration` for the original decision and `metric_coverage`
for what the evidence can prove now.

For a Codex receipt add `status` inside `response`. For a metered direct
CLI Run supply only `object`, `id` and `status` against a verified native
response. The model and usage supplements above require a hosted
request. The values `completed`, `failed`, `cancelled` and `incomplete`
supply a terminal. `in_progress` and
`queued` remain pending. Other values supply no known terminal. A receipt
with only `object`, `id` and `status` can update the result without changing
usage or the provider model.

For a separate tool observation, use the same `ingest evidence` envelope
and replace its `observation` with a minimal projection such as this one.

```json
{
  "source": "codex_tool",
  "instance_id": "provider-A",
  "session_id": "session-A",
  "thread_id": "session-A",
  "tool": {
    "call_id": "call-A",
    "attempt_id": "attempt-B",
    "previous_attempt_id": "attempt-A",
    "response_id": "response-A",
    "result": {"status": "failed", "exit_code": 1, "started_at_ms": 100, "ended_at_ms": 110}
  }
}
```

To supplement a guarded native Codex attempt, use the original `call_id`
(or stable item ID), `attempt_id: "native"` and the same instance, session
and thread. Omit `response_id` for that unlinked attempt. A distinct retry
needs a new attempt ID and `previous_attempt_id` pointing to its predecessor.
Never introduce another label for the same execution.

Omit `previous_attempt_id` for the first attempt or when the previous
attempt is unknown. A later submission can supply this relation on the
same attempt. An optional `retry_reason` uses the reasons listed below.
The optional native `ordinal` is a private locator only. Omit `response_id`
when there is no proven request association. Keep the association
consistent across attempts. Use the original thread and stable
native keys on every replay. Omit `result` while waiting and repeat the
same attempt with the result when available. Export no command, arguments,
output, path or message. A time interval alone cannot prove success.
These projections require a verified thread in the Run. An ordinal or
a matching label cannot establish that identity.

For a request retry, replace `observation` with a record like the one
below. Both endpoints must already exist in the same Run. Use only an
explicitly verified relation. A failure followed by a success is insufficient.

```json
{
  "source": "request_retry",
  "previous": {"runtime_id": "openai/codex", "instance_id": "provider-A", "session_id": "session-A", "thread_id": "session-A", "response_id": "response-A"},
  "next": {"runtime_id": "google/antigravity", "instance_id": "provider-B", "session_id": "transcript-B", "step_index": 3},
  "reason": "provider_error"
}
```

Allowed reasons are `provider_error`, `timeout`, `cancelled`, `incomplete`
and `explicit_retry`. Keep Run redos in `sync links`. In `report task`
inspect `outcomes.retries` for distinct request retries, verified tool
retry edges and linked Run redos. The intersection and
union count tokens once per comparable request. Missing links or
indivisible amounts leave those fields null. `report runs` and
the request outcome preview show only within-Run retry evidence.

Read `outcomes.requests` for the count and token amounts in each status
group. `outcomes.success_rate.denominator` counts confirmed terminals. Unresolved
or conflicting requests and incomplete request coverage limit the result
to a sample. A zero denominator gives a null rate. Neither request success
nor a tool result establishes delivery or acceptance.

`outcomes.tools` covers the new scoped observations. Check
`unresolved_results`, `timed_attempts` and `timing_conflicts` before
interpreting elapsed time. Only consistent intervals contribute to the
observed sum. A measured zero remains zero. With no verified interval,
`cumulative_ms` is null. Top-level task tool totals also include historical
tool records. Historical defaults supply no terminal evidence.

#### Member attribution and corrections

`report task X --members` expands the effective assignments in
`member_work.members`. Use `--json` to get the immutable `record_id`, storing
Run and current `tasks`, `agent` and `phase` objects. The linked Run totals
above this view always describe the original item X. Add one or more
`--include-task Y` options to take a union **only in the member view**.
All items must name the same repository.

- `assigned` counts selected requests and tool attempts once, with the
  attributable Token subtotal and its cost evidence. `shared` is a subset.
  `pooled` describes groups with unresolved recipients. A pool contributes
  to the union only if it contains every candidate. `unassigned` records
  withdrawals without a successor. Never add these columns.
- `observed_request_count` counts identified requests. An exact count needs
  a matching independent inventory for the same population. A narrower
  slice cannot inherit a Run's proof. `total_tokens` stays null when an
  unresolved allocation or an out-of-scope measurement prevents a total.
  A known subtotal can still be zero. A Run without a reading can leave
  `assigned.tokens` and its price known while `total_tokens` is null.
  An agreed empty inventory can prove that no requests need assigning.
  Summaries, tree coverage and process counters have no selectable
  request identities.
- `report runs X --run P` and `report breakdown X --by agent` show the
  storing Run and the effective executor. An agent is scoped to its Run.
  The executor's declared role and the observed phase are separate.
  `report doctor` lists membership gaps. In a frozen comparison, inspect
  each group's `member_work` and the union in `all.member_work`. Work
  spanning the group boundary is shown in `boundary`. It cannot increase
  both groups' comparison subtotals.

**Correct one request after the Run ends.** In this PowerShell 7 example,
`$art` names the executable and `$common` contains `--repo demo --data-repo`
and the directory argument. Use the original `$run`, UTC `$month`, linked
`$item`, an independently verified `$verifiedKey` and a fresh reference
`$independentReference` to the evidence. Choose a new private file `$proof`
outside the data repository. The preview writes no Run records.

```powershell
$report = & $art --json @common report task $item --members | ConvertFrom-Json -Depth 40
$row = @($report.member_work.members | Where-Object {
    $_.storing_run -eq $run -and $_.record_id -eq $verifiedKey
})
if ($row.Count -ne 1) { throw 'Check the Run and member key' }
$change = @{
    schema_version = 1
    run_id = $run
    observation = @{
        source = 'member_change'
        dataset = 'demo'
        reason = 'correct'
        evidence_id = $independentReference
        edits = @(@{
            record_id = $verifiedKey
            before = $row[0].tasks
            after = @{ axis = 'tasks'
                       tasks = @('gh:example/demo#2')
                       shared = $false }
        })
    }
}
$change | ConvertTo-Json -Depth 30 | Set-Content -LiteralPath $proof -Encoding utf8NoBOM
& $art --json @common ingest evidence --run $run --year-month $month --evidence-file $proof
```

Check `projected_run.before` and `after` for each affected item, including
agents, phases and estimated costs. Check the unchanged Run links, the
whole file and the dependencies in `publication`. Only after review repeat
the last command with `--expect-selection` and the returned selection.
Keep the same private input. After a competing change, inspect the current
assignment and re-evaluate the evidence. Never refresh a digest blindly.

**Allowed changes.** Supply a sorted, unique task list. One task is
exclusive. Two or more with `shared: true` are explicitly shared. With
`shared: false` they form a pool. Use `bind` for an initial fixed scope
within existing links, `correct` for an independently verified replacement
(including an item in the same dataset never linked to the ended Run), and
`withdraw` with an empty task list or null agent or phase to remove an
assignment. Copy the complete corresponding cursor into `before`. Each
entry in `edits` covers exactly one record and axis. A phase uses
`{"axis":"phase","phase":"review"}` with `research`, `implementation`,
`review`, `repair`, `verification` or `triage`. The phase leaves the
Run's initial role intact. A tool attempt has its own key. Selecting
a request never selects all its tools.

**Resolve a delegate.** Register the child with the verified parent
(`run start --parent P`), entry surface and root runtime. Use the original
Run P for corrections. Set `after` to `{"axis":"agent","agent":"C:root"}`
with the full child Run ID in place of C. For the example host launch above
include the following object as `observation.delegation`. Replace all
example identifiers with observed values.

```json
{
  "target_run": "run_01k6z8f7q2w9x4m3n5p6q7r8sa",
  "parent_thread_id": "host-A",
  "child_thread_id": "host-B",
  "delegation_id": "delegation-A",
  "first": 3,
  "last": 3
}
```

Use inclusive native positions. A first-level native Codex delegation
requires `native_codex: true` and the native parent and child thread IDs.
A handoff, common session, matching amount or model cannot prove a
delegation. For an independently verified local root, use the storing
Run ID followed by `:root`. This cannot convert a hosted delegate into
the root. ART checks the consistency of the evidence. The operator
remains responsible for the source of each assertion.

#### Work results and handoffs

Use `art --json report task TASK_ID --members` with the selected dataset
to find the storing Run and original record keys. Take the result from
an independent observation with an occurrence time. For example, an
authorized delivery receipt may establish that only part of a patch
arrived. Prepare this private export with the actual values and use the
[two evidence commands](#independent-request-evidence) to preview, review
and append it to the storing Run.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8sa",
  "observation": {
    "source": "work_result",
    "dataset": "demo",
    "task_id": "gh:example/demo#1",
    "evidence_id": "receipt-7",
    "output_id": "patch-A",
    "occurred_at_ms": 1796352970000,
    "records": ["<original record_id>"],
    "claim": {"kind":"delivery","status":"partial"}
  }
}
```

Supply a sorted, unique, nonempty list of records individually assigned
to the item. Use a unique evidence ID per observation. Keep the same
item, output ID, storing Run and records for every claim about that output.
For a new revision with a different set of members choose a new output ID.
ART publishes opaque references in place of the private output and receipt
IDs. Do not include comments, patch content, account names or raw responses.

| Claim kind | Other fields in `claim` |
| --- | --- |
| `delivery` | `status` is `delivered`, `partial` or `not_delivered`. |
| `adoption` | `status` is `adopted`, `partial` or `not_adopted`. |
| `acceptance` | `verdict` is `pass` or `changes`. Supply `reviewer` and, only with supporting evidence, the boolean `independent`. |
| `handoff` | `next` identifies work by the receiving Run on the same item. |

Both `reviewer` and `next` use an object with `run_id` and `record_id`.
Review `projected_run.before`, `projected_run.after` and
`projected_run.publication.requires_run` for the effect on outputs
and the Run needed for publication. Confirm only the exact selection.
A handoff records a transition between Runs. The active Run stays unchanged.
Replaying an identical receipt adds no work. A later correction can
detach the receipt from the current view. Check `analysis.gaps` and the
detailed evidence for both occurrence and registration times.

Read `member_work.analysis.outputs` for the contributing agents, reviewers,
self-checks and separate results. A tool success, delivery or merge alone
cannot prove adoption or independent approval. Positive independence
evidence requires a distinct reviewer working in review or verification.
A contributor to the output cannot provide that independent check. Nor
can a reviewer who had begun a repair on the same item when the verdict
was reached. That verdict counts as a self-check. A valid request-level
repair link identifies the participant even on a shared Run. Changing
or withdrawing a label preserves a verified native child, T3 delegate
or T3 root identity for this check. Unknown reviewer or
contributor labels cannot establish independence. A verdict reached
before the reviewer's first repair record stays independent. Set
`occurred_at_ms` to the time the verdict was reached, read on the clock
of the native records. Do not use the time you register it. ART never
places a verdict before the cited review record. When one of the
reviewer's repair records states no native time, an otherwise earlier
verdict supports neither result. Opposing claims remain `conflicting`.
Missing evidence stays `unknown`. See
[work analysis](architecture.md#work-analysis) for the ordering rule,
retry overlaps, cost scenarios and denominators.

**A separate model receipt.** To establish a Gemini model on one
Antigravity request, replace the whole `observation` above with a
[verified response binding](sources/antigravity_transcript.md#provider-model-evidence)
from an authorized source. The join must exist independently of the
transcript. Omit the observation if the join is unavailable.

```json
{
  "source": "gemini_generate_content",
  "binding": {
    "instance_id": "instance-A", "session_id": "session-A",
    "step_index": 3, "response_id": "response-A"
  },
  "response": {"responseId":"response-A","modelVersion":"gemini-4-neon"}
}
```

#### Preview identity and selection

```sh
art --json ingest inspect mcode --file "$log" --since-ms "$start" --until-ms "$end"
```

Read only a file and session that you are authorized to inspect. An ordinary
preview needs neither ART configuration nor a Run. It may read records outside the
selection to resolve context. Omit `--finalize` for a log that is still being
written.

Without a destination or `--evidence-file`, the preview reports the source
before the duplicate and ownership checks. It opens no Run and changes no
stored event. The standalone Copilot previews are file diagnostics.
It cannot prove ownership or coverage, or decide which model a commit should
declare. After you have checked the selection and the active Run, use the same
file, source options and bounds for an authorized import.

- **Source.** `identity.source` names the detected format. An empty Codex file
  can leave it unknown. `registry_version` names the bundled registry.
- **Models.** `identity.observed_models` groups requests by the spelling
  observed in the log. The
  [report rules](architecture.md#34-model-ids-modelrs) resolve `canonical_id`,
  and `registered` describes the resolved ID. For example, `MiniMax-M4` and
  `minimax/MiniMax-M4` stay in separate rows with the same registered ID.
  Check a declaration with `registry check`.
- **Unknown models.** An unknown or ambiguous name can contain arbitrary
  private text. Such names share one row with both IDs null and
  `registered: false`; the log and the import keep their spelling. The preview
  displays only spellings that the registry backs, without surrounding
  whitespace or control characters. Missing names and the `unknown` sentinel
  count toward `identity.unattributed_requests`.
- **Counts.** The `requests` of the rows and `identity.unattributed_requests`
  add up to the top-level request count. Tools, pending requests and Codex
  Desktop usage summaries contribute nothing to it. Claude Code session events
  state the usage of turns, so they report no requests,
  `request_count_known: false` and `turn_usage_records`, the same count as the
  report. The `turn_usage_records` of the rows and
  `identity.unattributed_turn_usage_records` add up to it.
- **Versions.** For T3 the source's engine version goes to
  `identity.runtime_version` with `runtime_version_reason` on failure.
  `identity.harness_version` stays null. For direct entry points,
  `identity.harness_version` is an observed engine version
  of three numeric parts. When it is null, `version_reason` is `missing` (no
  evidence), `conflict` (different versions), `invalid` (unsafe or unsupported
  text) or `redaction` (a public-event check failed). A redaction failure also
  withholds every model and counts all requests as unattributed. A source that
  requires a supported engine still rejects a log whose engine is missing or
  unsupported. Evidence at session level may be available even for an empty
  range.
- **Range.** `range.requested` holds only the given bounds, and `unit` names
  the selection unit of the source. The matching `first_*` and `last_*` fields
  are the minimum and maximum observed positions, null when nothing is
  selected. Time fields use Unix milliseconds, and `missing_times` counts the
  units without a usable timestamp.

| Source | Actual bounds in `range` | Version evidence |
| --- | --- | --- |
| Codex CLI | Whole execution, null unit and inclusivity | None |
| Codex Desktop | `first_ordinal`, `last_ordinal` of the selected complete log records | Session metadata `payload.cli_version` |
| Claude Code transcript | `first_request_at_ms`, `last_request_at_ms` from the attempt or earliest message record, and from `sent` for compactions | `version` on the records of the selected requests |
| Claude Code OTLP | Request bounds from `api_request` event timestamps | `app.version` of the selected events |
| Claude Code session events | `first_turn_at_ms`, `last_turn_at_ms` from published turns | `claude_code_version` of the `init` events of the selected turns |
| MiniMax Code | Request bounds from `message.timestamp` | None |
| Antigravity | `first_step`, `last_step` and request bounds from published planner responses | None |
| ZCode | `first_turn_at_ms`, `last_turn_at_ms` from published units | `session.version` |
| OpenCode | `first_seq`, `last_seq` of published assistant messages | `session_v2.version` |
| Copilot | None, null unit and inclusivity | None |

#### Confirm a direct import

For an authorized file and destination, supply all three of `--data-repo`,
`--repo` and `--run` to `ingest inspect`. Use the actual Run month on both
commands, especially across a UTC month boundary. Review the returned
`selection` with the range, identity, counts, gaps and redaction result.
Keep it local. For example, for a bounded MiniMax import:

```sh
art --json --data-repo "$data" --repo "$repo" ingest inspect mcode \
  --file "$log" --run "$run" --year-month "$month" --since-ms "$start" --until-ms "$end"
art --json --data-repo "$data" --repo "$repo" ingest mcode \
  --file "$log" --run "$run" --year-month "$month" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

For an import that must still own the active Run, keep `--run` on the
preview and replace it with [`--expect-run`](#guard-a-write-to-the-active-run)
on the write. Keep `--expect-selection` on that write as well. The first
guard checks the worktree pointer and the second checks the reviewed batch.

The preview reads the target Run without creating a producer or reserving
claims. It uses the import projection, including Claude coverage proofs,
prior Codex Desktop admissions and any registered backfill interval.
It returns no selection on redaction failure. Use this flow for the
[explicit imports](#explicit-imports) and Copilot OTel. Located snapshots,
turn listings, journal probes and the watcher have no direct confirmation.
T3 and Codex process metering still require their own execution evidence.

The confirmation reads the source under the data repository's writer lock.
It binds the canonical file and data root, session and source options,
requested and observed bounds, finalization, dataset, Run, month and the
evidence offered for writing. A change returns exit `2` with
`stale_selection` before appending. An independently invalid source or
destination can fail its own checks first. Review a fresh preview before
retrying. A match grants no permission and bypasses no validation.
Another Run can still acquire the records after preview and cause
`record_owned_by_other_run`.

Growth outside a range is harmless when the selection and its evidence
stay the same. A new in-range request, a result for a selected tool even
after the upper bound, a changed cumulative baseline, or a new usage
revision requires review. A Desktop revision includes its source end
ordinal. [Checkpointed imports](#resume-a-checkpointed-collection)
bind that ordinal up to the requested end and separately verify the
previously recorded prefix. A different producer alone does not change
the selection.
The JSON receipt echoes the confirmed `selection`. Exact replays write
zero events.

#### Copilot sources

Copilot has two readers. The OTel reader writes the accounting facts. The
journal reader only checks a session journal against an existing OTel import.
No Copilot command infers the Run from the active pointer: each one takes an
explicit `--run`.

| Command | Purpose |
| --- | --- |
| `art ingest copilot-otel --file <OTEL_JSONL> --run <RUN_ID> [--session <ID>] [--producer-id <ID>] [--year-month <YYYY-MM>] [--expect-selection <SELECTION>]` | Imports one source session of an [OTel file](sources/copilot_otel.md). |
| `art ingest copilot-session --file <EVENTS_JSONL> --run <RUN_ID> [--year-month <YYYY-MM>]` | Checks a [session journal](sources/copilot_session_journal.md) against the import and writes no event. |
| `art copilot watch --file <OTEL_JSONL> --run <RUN_ID> [--producer-id <ID>] [--year-month <YYYY-MM>] [--interval-ms <MS>] [--once] [--hook]` | Follows a growing OTel file and imports what is finished. |
| `art copilot install-hooks --otel-file <OTEL_JSONL> --run <RUN_ID> [--year-month <YYYY-MM>] [--event <EVENT>]... [--repo-hook] [--output <PATH>] [--force] [--print]` | Writes a hook file that runs one round of the watcher when an event fires. |

**Import.** `copilot-otel` imports one complete source session. It claims one
root `invoke_agent` unit per trace and writes the primary registration, the
requests and the tools of the session atomically. The Copilot App appends every
session to one file. `--session` selects one `gen_ai.conversation.id` from such
a file; without it a file of several sessions is rejected.

**Preview.** Standalone `art ingest inspect copilot-otel` and
`art ingest inspect copilot-session` report the counts of the file in
`phase0_copilot_otel` and `phase0_copilot_session`. They build no events, so
`events`, `requests` and `tools` are 0, and they reject the range options and
`--finalize` with exit code `2`. A [target-bound OTel preview](#confirm-a-direct-import)
also builds the import events. Repeat any `--session` on both commands.
Check the selected records separately from the file diagnostics.

**Journal.** `copilot-session` rejects a journal call that the import does not
hold. Its JSON reports `dry_run: true`, `events_written: 0` and
`reconciliation`.

**Watcher.** `copilot watch` runs a round every `--interval-ms` milliseconds, by
default 1000. The value must be above 0 unless `--once` or `--hook` limits the
command to one round. `--hook` reads the event JSON from stdin and imports the
session that the event names. The cursor stops at the earliest pending span, so
an invocation whose root span has not been exported yet is not skipped. A round
that finds nothing to import exits with code `0`, also while no file has the
watched name after a rename. A tool waits while the request it names has not
finished or may be in an archive that cannot be read now.

Rounds that share a file are serialized by a lock. A round waits for it up to 30
seconds and releases it before the pause between rounds. The private state in
`<data-repo>/.art/copilot-watch/` can be deleted: the published records and
claims are the authority.
[Following a growing file](sources/copilot_otel.md#following-a-growing-file)
states what the state holds, how rotated files and hook events are handled, and
the error codes.

**Hook file.** `copilot install-hooks` registers one round at `sessionEnd`, or
at each `--event`; an unknown event exits with code `2`. It writes to the first
of these paths that applies:

1. `--output <PATH>`.
2. With `--repo-hook`, `.github/hooks/art-copilot.json` in the current
   directory. Copilot runs it only after the folder is trusted.
3. `$COPILOT_HOME/hooks/art-copilot.json`, or
   `~/.copilot/hooks/art-copilot.json` when `COPILOT_HOME` is not set.

An existing file is refused with exit code `2` unless `--force` is given.
`--print` prints the JSON and writes nothing. The hook runs
`art copilot watch ... --hook` with a timeout of 60 seconds, as a Bash and a
PowerShell command. It names the data repository and repository key only when
you pass `--data-repo` and `--repo`; otherwise they are resolved when the hook
runs. The file holds local paths, so do not publish it.

### Synchronization (`art sync`)

`sync pr` and `sync task` write records of merged pull requests and closed
work items, `sync links` writes repair and retry links, and `sync rebuild`
loads the local cache. `sync pr --task`, `sync task --task` and
`sync links` check the work item as in [Work items](#work-items) before they
write.

#### Merged pull requests

```text
art sync pr --pr <N> --pr-range <A..B> --main-range <C..D> [--git-repo <PATH>]
            [--task <TASK_ID>] [--rework-rounds <N>] [--first-review-passed <BOOL>]
            [--rewrite <RUN:OLD:...:FINAL>]... [--keep-base <OLD>]...
            [--drop-rewrite <RUN:OLD:...:FINAL>]...
```

`sync pr` maps each commit of the pull request to the commit that landed on
the main branch and writes the `original_oid -> main_oid` mappings to
`data/v1/repos/<repo>/prs/<thousand-bucket>/pr-<N>.json`. ART resolves the
supplied ranges in the local repository. Git may fetch missing objects for
the comparison in a partial clone.

**Mapping.** ART pairs commits by position and `git patch-id --stable`. When
the patch IDs at one position differ, it replays the original commit onto the
parent of the landed commit, which recovers a commit whose hunk the new base
already contained. A pair that cannot be verified keeps `main_oid: null` with
an `unresolved_reason`; ART never resolves one silently.
[Architecture section 5](architecture.md#5-deterministic-rebase-sha-backfill-git_syncrs)
states the rules. For the replay:

- A replay that yields another tree or a conflict is recorded as
  `replay_tree_mismatch` or `replay_conflict`.
- Replay needs Git 2.40. Without it, or when the replay fails at runtime, only
  the patch IDs count: the pair stays unresolved, with
  `replay unavailable: <reason>` in `unresolved_reason`. `<reason>` is a
  stable classification with the exit code where it matters, for example
  `git merge-tree failed with exit code 128`. Git's raw error text may name
  local absolute paths, so it goes to stderr only and never into a record.
- `--json` adds `replay` with `supported`, `attempted`, `matched` and
  `unavailable`. `unavailable` counts both causes, and `supported` tells a
  missing capability from a runtime failure. The text output says which one
  happened.

Check `resolved` against `total_commits` even on success.

**Run links before a branch rebase.** Save the old tip before force-pushing.
Keep every commit and parent available in the local Git repository. If a Run
linked A before the PR branch was rebased to B and then to C, supply its Run ID
and all three full OIDs. Use the final PR range, even when the Run linked A.
The original link must name this PR or the Run must belong to the supplied
task. Check the history independently before naming a chain.

If you recovered an old tip with `git fetch --depth=1`, its parent may be
missing. Fetch enough history to include that parent and retry. ART can
replay a shallow tip when the parent is already present through another ref.

```sh
art --json sync pr --pr "$pr" --task "$task" \
  --pr-range "$base..$head" --main-range "$before..$after" \
  --rewrite "$run:$old:$middle:$final"
art --json report doctor
```

Give one `--rewrite` per Run and final commit. If that Run linked both A
and B, use one chain A → B → C. Two different chains for that Run and C
cause `rewrite_merge_chains` before the file is written. To correct a failed
Git check, supply the complete chain or omit the failed attempt on resync.

`resolved` still counts final PR commits. `run_links` is null when the
record has no chains. Otherwise it counts the currently resolved and total links,
including retained evidence, and lists failure codes. For example,
`"resolved":2,"total_commits":2` can accompany
`"run_links":{"resolved":1,"total":2,"unresolved":["rewrite_conflict"]}`.
Look up each unresolved OID in [`report doctor`](#diagnose-a-rewrite-chain).
If a candidate already lists the chain, inspect its verdict before retrying.
Do not append a second chain for a suffix such as B → C.
The [replay rules](architecture.md#run-links-across-branch-rebases) explain which evidence is required.

When all conflicted files were deliberately kept exactly as on the new
parent, review that decision and pass `--keep-base "$old"` for that step.
ART verifies the conflicted files and every remaining change. A manual edit
to a conflicted file stays unverified. Never append a second link to fix a
missing mapping.

**Review facts.** `--rework-rounds` is the verified number of review rounds
that led to revisions, `0` for confirmed zero rounds. Set
`--first-review-passed` to `true` or `false` from the first independent review.
Each omitted value is written as `null`.

In schema v1, `review_rework_rounds` is a required key whose value is `null` or
an unsigned 32-bit integer. Builds up to and including `v0.2.1` defaulted to
`0`. Reports count a stored zero as zero rounds, and only the review history
can tell an old default from a confirmed zero. Update readers and validators
that require an integer before you share records with `null`.

**Repeated sync.** Supply the ranges, associated task and known review facts again.

- ART retains verified chains for the same landing. You can omit them or
  resubmit the same chain without repeating `--keep-base`. If a commit or
  blob is missing or Git cannot replay a step, only the identical verified
  chain can reuse its evidence. A conflicting result or changed landing stops
  the write with `rewrite_evidence_conflict` and a specific reason.
- A chain with `unresolved_reason: null` in the PR file passed Git verification.
  A competing PR or missing Run file can still leave it unresolved in
  `run_links`. Restore the missing data or correct the competing mapping
  and rebuild the cache. This needs no new Git evidence. Only chains with
  a stored failure code can be omitted to discard them.
- **Wrong PR number.** Check the saved chain and ensure the earlier objects
  are available for verification on the right PR. Resync the mistaken PR
  with its correct ranges and `--drop-rewrite "$run:$old:$middle:$final"`,
  listing exactly the versions in that PR file. Repeat the option for each
  mistaken chain. Then sync the correct PR with `--rewrite`. This removes
  the selected evidence from the mistaken PR and keeps the original Run
  links. Never drop a chain to clear a temporary conflict.
- The existing record must be a readable, writable regular file. ART parses it,
  checks that its repository and PR number match the destination, and checks
  the original bytes again before it replaces the file. Resolve an identity
  conflict or an unreadable record before you retry. Historical spellings of
  the repository key follow the same rules as for reports.
- A new record may not contradict an active
  [repair link](#repair-and-retry-evidence) to a review round of this pull
  request. If it changes the work item or states fewer rounds than the linked
  one, it is refused with `linked_review_conflict`.
- On Unix, a replacement preserves the owner, group and read, write and execute
  permissions. On Linux, ART also restores and verifies the POSIX access ACL
  before it writes content. If the first lookup reports no ACL (`ENODATA`) or
  no support for it (`EOPNOTSUPP`), ART still verifies ownership and
  permissions. Any other ACL error stops the replacement.

Validation and index rebuild check the repository key, record directory,
thousand-bucket and file name against the recorded PR identity. They also
recognize PR records misplaced under `tasks/`. A conflict reports the actual
and expected paths and stops the PR import.

#### Work items without a pull request

`art sync task --issue <N> --task <TASK_ID> [--status closed] [--note <TEXT>]`
records the closure of a work item that has no pull request, such as a research
or review issue, in
`data/v1/repos/<repo>/tasks/<thousand-bucket>/task-<N>.json`.

#### Links

`art sync links --file <PATH> [--dry-run | --expect <PREVIEW>]` adds a batch of
repair and retry links to a work item. See
[Repair and retry evidence](#repair-and-retry-evidence).

#### Cache rebuild

`art sync rebuild [--db <PATH>]` loads the local [cache](#cache-file) from the
JSONL and JSON files of the dataset, idempotently, and reports `db` and
`events_ingested`. Unlike a report, it also fails when a stored
[link](#repair-and-retry-evidence) is stale.

### Publication (`art publish`)

```text
art publish (--task <TASK_ID> | --run <RUN_ID>) --via <pr|push>
            [--auto-merge [--merge-method <merge|rebase|squash>]]
            [--remote <NAME>] [--base-branch <BRANCH>] [--dry-run | --expect-scope <SELECTION>]
```

`art publish` sends the records of one unit to the remote of the data
repository.
[Architecture section 7](architecture.md#7-publication-publishrs) explains the
design.

**Selection.** `--task` selects every Run file of the dataset that links the
work item, Runs that link other work items too included, and the PR, task and
link records of the work item. `--run` selects one Run file. ART refuses a Run
that has not ended (`run_not_ended`) or links no work item
(`run_without_work_item`), and a unit that selects nothing.

A [local draft](#local-drafts) is excluded even during an interrupted
resume. Selecting it explicitly by Run ID fails with `run_is_draft`.

**Confirmation.** Preview every changed unit with `--dry-run`. Require
`base_current: true`, read the actual file changes and check the destination
and affected pull requests. After authorization, replace `--dry-run` with
`--expect-scope <selection>` using the top-level result. Repeat the same
dataset, unit, remote, base branch, mode, auto-merge and merge method.
The selection covers every selected logical and tracked path and its exact
bytes, the local data checkout, baseline commit, destination branch and
effective fetch and push URLs. A PR push also requires the reviewed branch
head or its continued absence. A retry can reuse the earlier selection when
the branch already holds the reviewed candidate and needs no push.
Even a file listed as unchanged participates. A missing or stale
confirmation stops a changed publication before push or forge operations
(`publication_scope_changed` or `member_scope_changed`). Review again on
change. An unchanged baseline comparison needs no confirmation.

**Corrections and results.** Task selection follows original links and both
sides of [member changes](#member-attribution-and-corrections), even
after a withdrawal. A file can contain work for several items. Review
`files`, `member_scope.affected_tasks` and `member_scope.required_runs`
with `--dry-run`. All delegation, reviewer and handoff endpoints in the
history must be selected or already present at the baseline. A missing
endpoint stops publication. Review the missing Run separately. When present,
`member_scope.selection` equals the top-level `selection`.

**Steps.** The working tree, index and branch of the data repository do not
change.

1. ART fetches the baseline branch and, with `--via pr`, the branch of the
   unit, after it checked the URLs of the remote as **Remote** describes. The
   remote is `origin` and the baseline its default branch unless `--remote`
   and `--base-branch` name others. Only then does ART read the files.
2. It compares each file with the baseline and stops with exit code `2` when a
   published fact would be lost: a Run file must extend the records the
   baseline holds (`run_record_rewritten`), and a link file must keep its facts
   (`link_record_rewritten`).
3. It copies the files that differ into a temporary worktree of the baseline
   commit and stages them. There, the checks of `art validate` and of `--base`
   run on exactly what will be committed. Any violation exits with code `2`
   before anything is pushed.
4. It commits and pushes unless it can reuse a validated branch as described
   below. With `--via pr` it then opens or reuses the pull request.

**File status.** When every file is `unchanged`, the command reports that there
is nothing to publish and exits with code `0`.

| `status` | Meaning |
| --- | --- |
| `unchanged` | Equal to the baseline, line ends aside. Not published again. |
| `added` | Not in the baseline. |
| `appended` | A Run file with more records than the baseline holds. |
| `updated` | A PR or task record that `sync` rewrote, or a link file with more facts. |

**Archives.** A record directory or PR number range that links to an archive is
published at the path Git tracks, inside the archive. The baseline must hold
the same link, so that its data repository reaches each file where the local
layout does (`layout_differs`). A link that leads out of the temporary worktree
is refused.

**Commit.** The commit message and the title of a pull request are
`data(<dataset>): record <work item or Run ID>`, with the published files in the
body.

**`--via push`** pushes the commit to the baseline branch. A remote that moved
since the fetch rejects the push; run the command again.

**`--via pr`** uses the branch of the unit, `art/<dataset>/task-<number>` or
`art/<dataset>/<run_id>`.

- Everything that the branch changed since it left the baseline must survive
  the publication. The file published now must extend each of its Run files, and
  any other file must already be in the baseline. A branch with records that
  the data repository lacks, for example pushed from another clone, stops the
  publication with exit code `2` (`unit_branch_ahead`). Bring those records
  into the data repository first.
- If the records match, ART still validates the full candidate on the reviewed
  baseline, including ownership across Runs. It reuses the branch without a
  push only if its entire Git tree matches the validated tree, including all
  paths, file types, modes and contents. A mismatch exits with code `2`
  (`unit_branch_tree_mismatch`) before opening a PR or enabling auto-merge.
  Check the full branch diff and reconcile it with the baseline before retrying.
- If the records need updating, ART makes a new commit on the baseline using
  the reviewed branch head. This can happen when a shared Run reached the
  baseline through another work item with more records than the branch holds.
- The new commit replaces the branch only while the branch is still at the head
  fetched before the files were read. If another publication lands in between,
  this push fails, so older files never replace newer ones. Publishing again
  reads the newer files.
- The open pull request from the branch into the baseline branch is reused.
  If there is none, ART opens one. Only a pull request whose head is the branch
  of the data repository itself counts, never one from a branch of the same
  name in another repository, such as a fork. It must show the commit just
  pushed: GitHub is asked again for about seven seconds, and one that still
  shows another head ends the command with exit code `1`, after the push and
  without auto-merge. Publishing again checks it once more.
- Before a push updates a branch that already exists, ART lists every open pull
  request from it in the data repository, into any base, and reads its merge
  state. One with auto-merge on or in the merge queue stops the publication
  with exit code `1` before the push, unless it is the pull request into the
  baseline branch and `--auto-merge` is given: that flag covers only the pull
  request it turns auto-merge on for. One whose merge queue cannot be read
  stops it too, with or without `--auto-merge`. The list does not show pull
  requests in other repositories, which a branch of a fork can have, so ART
  never updates an existing branch when GitHub reports the data repository as
  a fork or does not say that it is none. A new branch, and a branch that
  already holds the files, need no such check. ART does not detect a pull
  request from the data repository into one of its own forks: where the data
  repository has forks,
  [check every pull request of the branch](../skills/agent-run-tracker/references/reconciliation.md#check-the-affected-pull-requests)
  before you publish.

**Auto-merge.** `--auto-merge`, with `--via pr` only, turns on auto-merge while
the head of the pull request is still the commit of this publication
(`gh pr merge --auto --match-head-commit`). GitHub turns auto-merge on, and
reports the merge queue, only through its GraphQL API. With `--auto-merge`, ART
makes a GraphQL request before anything is pushed. Where GraphQL is unavailable,
it exits with code `1`, pushes nothing and never publishes without auto-merge in
its place.

- That check applies only when auto-merge is turned on. Once on, auto-merge
  stays on for later pushes of anyone with write access, so a later publication
  of the unit merges as well once its checks pass.
- Without `--auto-merge`, the setting of a reused pull request stays as it is:
  ART never turns auto-merge off. The check before an update, under
  `--via pr`, stops a push that a pull request with auto-merge on or in the
  merge queue would merge. Turn auto-merge off with `gh pr merge --disable-auto`
  or take the pull request out of the queue, or give `--auto-merge` for the pull
  request into the baseline branch once the records may merge with it.
- A data repository with a merge queue needs no `--merge-method`. Without a
  queue, give one, or the pull request stays open without auto-merge and the
  command exits with code `1`.
- The rules of the data repository decide whether and when the pull request
  merges.

**Remote.** ART takes the repository of the pull request from the first fetch URL
of the remote, and `git push` sends the commit to every push URL
(`git remote get-url --push --all`). Both modes require every push URL to
name the repository of the fetch URL. With `--via pr`, ART checks them all before
anything is fetched or asked, in a dry run too, and stops with exit code `1`
unless:

- Every URL is HTTPS at its default port, or SSH. `gh` reaches the API of a host
  only at its default HTTPS endpoint, and an endpoint at another port or through
  plain HTTP may be another service. The port of SSH is only the transport of
  Git.
- Every push URL is the fetch URL as written, or names the same GitHub
  repository, case aside. A port other than the default one counts only with
  the same scheme and port in both.

Messages show these URLs without their user part, query or fragment, which can
hold a token.

**Login.** `git` and `gh` use the login you already have; ART reads no token.
`--via pr` supports GitHub remotes only and needs `gh`, installed and logged in
to the host of the remote. Every `gh` call names that host, so `GH_HOST` cannot
send it to another one. Before it pushes anything, ART reads
`gh api repos/<owner>/<repo>`: the call must succeed, and GitHub must report the
repository under the name that the remote gives. Point the remote at the current
address of a renamed or moved repository first. When the publication pushes or
turns on auto-merge, the login must also be able to push, where GitHub reports
that. A retry that only reads back the pull request of a branch that already
holds the files needs no push access.

Finding, opening and reading pull requests use only the REST API through
`gh api` (`GET` and `POST /repos/<owner>/<repo>/pulls`,
`GET /repos/<owner>/<repo>/pulls/<number>`), reading every page of a list, so
`--via pr` also works where GraphQL and the `gh pr` commands built on it are
closed. Only auto-merge and the merge queue need GraphQL.

Publishing from a fork is not supported. Without push access to the data
repository the publication stops before the push, and records have to be
submitted from a fork by hand.

**`--dry-run`** lists the files and how each differs from the baseline. It
fetches nothing, creates no worktree or branch and pushes nothing. It compares
with the local remote-tracking branch and reports in `base_current` whether
that is still what the remote names. For a PR, it reads the unit branch
head without fetching or comparing its contents. If the pin cannot be read,
the preview reports `art_pin.status: unconfirmed` with `pin_unavailable`.
If an object required to compare the selected records is missing, the
preview fails. Obtain the required objects separately and preview again.
The real publication checks the contents and applies the push lease.

**JSON.** `--json` reports:

| Field | Value |
| --- | --- |
| `dataset`, `task` or `run`, `via`, `dry_run`, `remote`, `base_branch` | The request as resolved |
| `base`, `base_current` | The baseline commit; `base_current` in a dry run only |
| `selection` | Local file and destination confirmation for `--expect-scope`. Keep it out of published records. |
| `files` | For each file, `path` relative to the data repository, `git_path` as Git tracks it, `kind` (`run`, `pr`, `task` or `links`) and `status` |
| `published` | Whether a commit was pushed |
| `branch`, `commit` | The branch, and the commit pushed or the head of the branch that already held the files |
| `pull_request` | `number`, `url`, `created`, `auto_merge`, `in_merge_queue` and, when that is `null`, `merge_queue_unknown` |
| `pull_request_unknown` | `true` when a lookup or an attempt to open the pull request failed without an answer, so it is not known whether the branch has an open pull request |
| `art_pin` | Added when this build does not match the [pinned release](#pinned-release) at `base`, which ART checks before it pushes anything |

`created` is `true` when this publication opened the pull request, `false` when
it reused one, and `null` when the pull request was found open after a failed
attempt to open it. `auto_merge` and `in_merge_queue` are what the forge reports
afterwards. When GraphQL cannot be read, `auto_merge` is read through REST and
`in_merge_queue` is `null`, never `false`, with the reason in
`merge_queue_unknown`; the text output says that the merge queue is unknown.

**Publication failures** still exit with code `1` for runtime errors. The
JSON diagnostic retains all known receipt fields. A failed push can leave the
remote state unknown. In that case `push_outcome_unknown` supplies `branch`
and `attempted_commit`, omits `published` and sets `steps.push` to `unknown`.
Compare the remote head with that commit before deciding what to do.
`fetch_base` and `fetch_branch` track local remote-tracking updates.
They can complete before validation or authorization fails. `local_commit`
tracks preparing the candidate in a temporary worktree. None of these
steps implies a remote write.

After a confirmed push, a failed PR lookup returns `pr_lookup_failed`,
`published: true`, `commit`, `pull_request_unknown: true` and the file receipt.
The steps show a completed push, a failed lookup and no PR creation attempt.
Reusing an existing branch can also return a `commit`, with `published: false`
and `steps.push: "not_started"`. Check the branch, PR head and merge settings
before continuing. A failed PR creation or auto-merge request can itself have
an unknown outcome. Recheck the authorization for any remaining write.
A retry can reuse the branch and open PR without another push only after
ART validates the candidate and verifies the entire tree.

### Reporting & diagnostics (`art report`)

| Command | Question it answers |
| --- | --- |
| `report task <TASK_ID>` | What did this work item use? |
| `report summary` | How many Runs, work items and requests does the dataset hold? |
| `report doctor` | Which records need attention? |
| [`report breakdown <TASK_ID>`](#work-item-breakdown) | How is the use of a work item distributed over roles, harnesses, models or outcomes? |
| [`report links <TASK_ID>`](#repair-and-retry-evidence) | Which Runs or requests are linked as repair or retry? |
| [`report compare --cohort <FILE>`](#comparing-work-items) | How do groups of work items compare? |
| [`report runs <TASK_ID>`](#run-details-within-a-work-item) | What did a Run of the work item use? |

Check the destination and the [cache path](#cache-file) first, and pass a
verified `--db <PATH>` to every query. Each new query reads the data again and
can see later records.

#### Output formats

Every report has four formats. The three flags `--pretty`, `--compact` and
`--json` are mutually exclusive (exit code `2`).

| Flags | Format |
| --- | --- |
| None, or `--pretty` | Pretty: sections, status symbols and separated thousands. Only Pretty uses color; pipes and `NO_COLOR` disable it and keep the layout. |
| `--compact` | One row per fact, with a fixed label, a vertical bar as separator and named fields. Use it for an agent that reads a summary. |
| `--json` | The full result, indented, unless you [select task fields](#select-task-fields). |
| `--json --minify` | The same JSON object on one line with a final newline. All selected rows, the field order, numbers, nulls and whitespace inside strings are preserved. |

```sh
art --repo "$repo" --data-repo "$data" report task "$task"
art --repo "$repo" --data-repo "$data" report task "$task" --compact
art --json --repo "$repo" --data-repo "$data" report task "$task"
art --json --minify --repo "$repo" --data-repo "$data" report task "$task"
art --json --repo "$repo" --data-repo "$data" report task "$task" --minify
```

The last two commands are equivalent. The CLI never switches formats based on
the terminal width, destination or caller.

- Request JSON on the first query when you need the full work item, all
  warnings or an exact aggregate. For one Run, use
  [Run details](#run-details-within-a-work-item).
- `--minify` without `--json`, with either text flag, or outside `report` exits
  with code `2`. Repeating it across command levels also exits with code `2`
  and reports `argument_conflict` in JSON mode.
- Errors go to stderr and leave stdout empty. Check the
  [exit code](#5-exit-code-contract) before you parse stdout.

#### Select task fields

For the Run count, token bounds and reasons for gaps, start with a small
JSON object. Use the same ART build and a frozen copy of the data for
all the queries below. Each invocation reads the files again.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" \
  --fields total_runs,complete_runs,total_tokens,metric_coverage.total_tokens,uncertain_coverage
```

On the [two example Runs](../examples/first-report) for `demo` and
`gh:example/widget#42`, the result has `total_runs: 2`, `complete_runs: 0`
and `uncertain_coverage: true`. The exact `total_tokens` is `null`.
The nested `metric_coverage.total_tokens` has `state: "lower_bound"`
and `value: 0`. Its `reasons` include a missing counter baseline.
Zero here leaves the true amount open. An exact zero requires
`state: "exact"`. Neither `unknown` nor `not_applicable` has a value.
See [effective coverage](#effective-coverage).

Use one comma-separated list of distinct names, with no spaces. These
are the supported selections. Dotted names keep their enclosing JSON
object. Omitted fields supply no evidence. Selected values retain the
types, precision, nulls and scope of the full report with the same flags.

| Selection | Names |
| --- | --- |
| Work item and Run counts | `task_id`, `total_runs`, `shared_runs`, `complete_runs`, `failed_or_cancelled_runs`, `no_commit_runs` |
| Token and cost amounts | `input_tokens`, `observed_input_tokens`, `output_tokens`, `observed_output_tokens`, `total_tokens`, `estimated_cost_usd`, `observed_estimated_cost_usd` |
| Evidence | `uncertain_coverage`, `request_coverage`, either `metric_coverage` or `metric_coverage.total_tokens` |
| Member scope | `member_work.tasks`, `member_work.total_tokens`, `member_work.gaps` |
| Collections with optional pagination | `runs`, `coverage_warnings`, `member_work.members` (requires `--members`) |

For example, read the first two warnings, find a Run ID, then look up
that exact Run and inspect member assignments.

```sh
art --json --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" --fields coverage_warnings --limit 2
art --json --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" --fields total_runs,runs --limit 1
art --json --repo "$repo" --data-repo "$data" report runs "$task" --db "$cache" --run "$run"
art --json --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" --members --fields member_work.tasks,member_work.members --limit 5
```

Set `run` to the full `runs[].run_id` from the second query. For the
example, the first query also returns this metadata.

```json
{"page":{"field":"coverage_warnings","offset":0,"total":3,"returned":2,"next_offset":2}}
```

Repeat the first query with `--offset 2` for the remaining warning.
Follow `page.next_offset` until it is `null`. A positive `--limit` pages
exactly one selected collection. The zero-based offset defaults to zero.
At or beyond the end the page returns no rows. An empty member list
stays absent as in full JSON, with `page.total` zero when paged.
Without a limit all selected rows are returned and `page` is absent.

Rows follow the original arrays in order. Run rows use Run ID order,
members use storing Run then record ID, and warnings keep report order.
Totals and coverage on every page describe the entire selection. Never
add them across pages. [Additional work items](#member-attribution-and-corrections)
extend only the member union. To read mutable data in one snapshot, omit
`--limit` and `--offset`. Projection limits output size. ART still
computes the task report before selecting fields.

These options require `report task` and `--json`. Unknown, empty, repeated
or overlapping fields, conflicting formats, a missing `--members` for
member rows, invalid limits and offsets, or `--offset` without `--limit`
exit with code 2 before a cache is opened. JSON errors for these options
use `kind: "validation"` and `error: "invalid_arguments"` on stderr.
Stdout stays empty.

#### Task, Summary and Doctor

In these three reports both text formats show counts first and then select
examples, the same ones in the same order. A shown fraction counts displayed
items over all items in that collection; follow the details hint for the
complete JSON. Model distributions show the top three entries by count, with
ties broken by name, and list up to two unregistered models separately.

An empty selection does not establish that the data repository is correct.
Compare validation and Run counts against expectations even with exit code
`0`.

**Task** shows up to three Runs and prioritizes failures, cancellations, aborts
and incomplete evidence. Distinct, rare problems come before repeated examples.
Each row keeps the full ID, role, status, effective coverage and gap of its
Run.

- Each displayed Run with a gap counts toward the warnings shown. If a gap
  reason appears only on omitted Runs, a separate warning gives one
  representative Run ID and the number of Runs with that reason, and counts as
  one displayed warning. Other coverage warnings are grouped independently.
  Check `uncertain_coverage` and `coverage_warnings` independently.
- `complete_runs / total_runs` measures Run coverage only.
- A shared Run counts whole under each of its work items. In JSON,
  `shared_runs` counts these Runs, and each entry of `runs` includes `task_ids`
  and `shared`.
- Unknown token totals are `null` in JSON and `unknown` in text.
- Keep request records, turn records, cumulative snapshots and Run summaries
  apart. `turn_usage_records` counts the usage of one model in one turn.
  `single_model_requests` remains a record count. For tasks with T3 Runs,
  top-level `request_count_known` follows the independent proof. Other
  tasks keep its legacy record-based meaning. A shared Run inventory
  cannot close an individual task. Use `request_coverage` for distinct requests
  in task and breakdown totals, individual Run details, comparison slices,
  repository summary and doctor reports, and Codex, Antigravity or explicitly
  contextualized previews. Its `observed_request_count` counts
  identified members. `exact_request_count` stays null without independent
  coverage evidence and its nested `request_count_known` is true only for a
  non-null exact count. See [membership gaps](architecture.md#37-request-membership).
- Review [outcomes and retries](#request-outcomes-and-retries) separately from
  Run status and token coverage. Later evidence regroups existing work.
- The API time of a Run is an aggregate in milliseconds. Tool attempts, logical
  calls, cumulative time and active union time have distinct fields.

**Summary** counts each Run once.

- `complete_runs` counts Runs of complete coverage, and `lower_bound_runs` those
  that miss nothing but lower bounds, as Doctor defines them. No Run counts in
  both.
- `total_tasks` counts distinct nonempty work items across Run links and synced
  PRs.
- `total_requests` sums the records in `model_effort_requests`. These can
  include snapshots and turn records, so the displayed count of model records
  alone cannot establish the actual request count.

**Doctor** counts items, which can overlap on one Run, and shows up to two
examples per category. Check every array even on success. In the Compact format,
the `Doctor` row holds `items` and the counts in the third column:

| JSON field | Content | Compact | Item |
| --- | --- | --- | --- |
| `completeness_gaps` | Runs that are not complete and miss more than lower bounds | `coverage` | Each |
| `lower_bound_runs` | Runs that miss nothing but lower bounds | `lower_bound` | No |
| `open_runs` | Runs without an end that started more than a day before the report, with `started_at_ms`, such as a deferred Run that nobody closed with `art run finalize` | `open` | Each |
| `unresolved_commits` | Commit links without a landed commit, with the full original OID | `unresolved` | Each |
| `missing_rework_rounds` | Synced PRs whose rework count is unknown | `missing_rework` | Each |
| `unregistered_models` | Model names that the registry does not hold | `unregistered` | Each |
| `unpriced_models` | Models without a pricelist entry, omitted when empty | `unpriced_models` | Each |
| `unpriced_missing_timestamp_requests` | Requests without a timestamp to select a price | `unpriced_missing_ts` | One if above 0 |
| `unpriced_before_pricelist_requests` | Requests before the first effective date of their model | `unpriced_before_pricelist` | One if above 0 |
| `unpriced_missing_rate_requests` | Requests that need a rate the pricelist lacks, with the details in `unpriced_missing_rates` | `unpriced_missing_rate` | One if above 0 |
| `unpriced_incomplete_usage_requests` | Requests whose usage is too incomplete for an exact price | `unpriced_incomplete_usage` | One if above 0 |
| `art_pin` | Comparison with the [pinned release](#pinned-release) | `Pin` row | One unless `matched` or `absent` |
| `registry_version`, `pricelist_version` | Versions of the bundled registries and pricelist | Same names | No |

- **Lower bounds.** A Run that is not complete belongs to `lower_bound_runs`
  when it was ended as `complete`, or as `partial` with a gap reason, and when
  every reason of its effective coverage is
  [`codex_compaction_unverified`](sources/codex_cli_jsonl.md#context-compaction),
  `transcript_unrecorded_calls`,
  `otel_delivery_unconfirmed`,
  [`unseparated_turn_usage`](sources/claude_code_session_events.md#usage) or
  `uncollected_tail`, with the
  `missing_response_records` that `uncollected_tail` qualifies. A Run ended as
  `unknown`, or as `partial` without a reason, stays among the gaps. Reasons
  are read as recorded, also those of a [restored Run](#restore-a-run). The
  affected usage totals are lower bounds. The Run needs no action.
- **Transcript checks.** `coverage_checks` of a Run in either array names the
  checks that its
  [coverage proofs](sources/claude_code_transcript.md#report-rule) miss, in
  order, when its Claude Code transcript requests keep
  `transcript_unrecorded_calls`. It is omitted when empty. The text formats
  show up to two examples under `Transcript checks`, grouped by the checks they
  miss. These count as no item.
- **Commits.** An unresolved commit without a recorded reason has an unknown
  cause. A link that an earlier release recorded with an abbreviated OID
  resolves only to the one commit of all PR records that starts with it, and
  only when the `Agent-Run:` trailer of that commit names the Run of the link
  or the link names the PR of that commit
  ([architecture section 5](architecture.md#5-deterministic-rebase-sha-backfill-git_syncrs)).
  Otherwise its reason is `abbreviated_oid: no single PR commit attributed to
  this Run or to the linked PR starts with it`.

#### Diagnose a rewrite chain

Suppose one Run linked A, B and C. The final PR commit C landed, but the
supplied chain A → B → C failed verification. `art --json report doctor`
lists A and B separately in `unresolved_commits`. Both show the same
candidate. The entry for B can look like this.

```json
{
  "run_id": "run_01m909mq86pspgg5e6rbqfn55g",
  "original_oid": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "pr_number": null,
  "unresolved_reason": "rewrite_conflict",
  "rewrite_candidates": [
    {
      "pr_number": 175,
      "first_oid": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "final_oid": "cccccccccccccccccccccccccccccccccccccccc",
      "chain_reason": "rewrite_conflict"
    }
  ]
}
```

- **No candidate.** ART omits `rewrite_candidates`. For `unmapped_commit`,
  check whether the commit survived the rebase before supplying evidence.
- **Failed chain.** The inner `pr_number` identifies the PR containing
  the evidence. The outer `pr_number` still belongs to the link.
  `chain_reason` covers the whole path. It cannot tell whether A → B or
  B → C conflicted. Inspect the original history and the recorded
  `commit_rewrites` before correcting the chain.
- **Verified chain.** A successful mapping leaves no unresolved entry for
  these links and counts once in the Run. If Git verified the chain but the
  current dataset blocks it, `chain_reason` is `null` and
  `projection_reason` explains the obstacle. This optional field can also
  accompany a stored failure when the current diagnosis differs.

An independent link reason takes precedence. Otherwise, a single candidate
supplies the current reason and multiple distinct explanations yield
`rewrite_ambiguous`. JSON lists all distinct candidates in PR and endpoint
order. Text and Compact show up to two per displayed link, with 12-digit
OIDs. Candidates add no doctor items. Rebuilding from the same records
requires neither Git objects nor changes to published Runs.

#### Effective coverage

A partial request or logical tool call makes the effective coverage of its Run
partial in all reports and `run list`, even after `run end` declared complete
coverage. This also applies to existing records.

- Missing input or output leaves that full token total unknown. An omitted
  cache-read, cache-write or reasoning count also leaves its subtotal unknown.
- `observed_input_tokens` and `observed_output_tokens` retain the known
  portions of input and output.
- A missing latency or tool status does not erase measured tokens.

Use `metric_coverage` in JSON for a task, each entry of `report runs`, a
breakdown, a whole-Run comparison slice such as `all.included`, and doctor
for the repository. Compare like selections. A shared Run counts once in a
selection, even when several work items link it. Individual work items
cannot use a shared Run's inventory to establish their own exact counts.
Repeated cumulative readings with ambiguous ownership can prove a joint
increment for the selected group while leaving individual shares unknown.
A comparison's direct-only subsets keep their existing direct amounts.
Use the separate member analysis for revised assignments.

An uncovered Run with no usage reading prevents exact token and cost
totals even if all other Runs are complete. A subtree summary can cover
an empty descendant. Missing Run API readings limit the API total.
For an incomplete comparison selection, duration sums are lower bounds
when measured and unknown otherwise. This also applies to measured zero.

Each metric has `state`, `measured`, `eligible` and a `reasons` map. Only
`exact` and `lower_bound` have a `value`. Zero is a possible value in both
states. `unknown` means insufficient evidence. `not_applicable` means the
metric has no applicable population. Counts describe the observed sample.
They cannot certify that a missing tail is empty. A reason counts the
objects it affects, including distinct absent inventory members. A gap
without a known list counts once per affected Run. Reasons can overlap.
Each Run with an agreed inventory contributes its own missing and unexpected
members, even if another Run has no usable inventory. A repeated claim
for the same absent member counts once. Tree overlap counts affected parents.
For `missing_compaction_response`, count distinct missing responses per Run.
Repeated snapshots or direct Desktop markers naming the same response
contribute one gap. Reimporting the original range can clear a matching
gap even if the response lies outside the range. Its tokens belong only
to a selection that includes the response. If any Desktop sources on the
Run still report a historical gap without response identities, add one
for the Run to the known count. Two known missing responses and one or
more such historical sources give a lower bound of three. Reimport each
original range to replace its source's historical estimate.

The older `request_coverage.gaps` describes the union of selected Runs.
It can report `unexpected_members` only with a consistent inventory for
every Run. If one Run lacks an inventory, inspect
`metric_coverage.requests.reasons` for differences proven in other Runs.

| Metric | Evidence and unit |
| --- | --- |
| `requests` | Distinct identified members. Only an independent inventory can close the population, including an explicitly empty one. |
| `input_tokens`, `uncached_input_tokens`, `cache_read_input_tokens`, `cache_write_input_tokens`, `output_tokens`, `reasoning_output_tokens`, `total_tokens` | Proven token amounts. Sample sizes count usage records. Tree totals and components can have different coverage. |
| `estimated_cost_usd`, `cost_basis`, `cost_by_basis` | Estimated amounts and their evidence. Keep incompatible bases separate. Missing prices do not imply free usage. |
| `tool_results` | Attempts with a resolved observation. A verified nonterminal poll resolves the poll only. Use `outcomes.tools.confirmed` for confirmed terminals of supported attempts. |
| `tool_cumulative_time_ms`, `tool_active_time_ms` | Sum and within-Run union of measured call intervals. A genuine zero interval differs from a missing end. |
| `requests_with_latency`, `request_latency_sum_ms` | Requests with latency and the sum of those measurements. Prefer native latency, then verified planner evidence. |
| `run_api_duration_ms`, `reported_wall_ms`, `reported_wait_ms` | API coverage, declared wall time and explicitly reported known wait, in milliseconds. Do not infer waiting time from gaps between Runs. |
| `harness`, `runtime`, `model`, `provider_model` | Identified Runs, measurements with known runtime, attributable measurements and hosted records with provider-reported model. |

The current `gap_reason` lists a code once. A start declaration of
`pending_tool_result` or `unresolved_tool_results` limits tool results
and times while the Run is open, even when every observed tool has a
result. The latter appears as `unscoped_tool_gap` in the metrics.
For an ended Run,
`end_declaration` retains its end time, completeness, original reasons and
any scoped tool counts. Doctor lists scoped originals in `end_declarations`.
A matching later result can discharge one named attempt. The umbrella
`unresolved_tool_results` remains until all named gaps resolve. A conflict
can reopen it. Missing model responses, unscoped declarations and other
independent gaps survive. A verified result outside an import range can
resolve a reference without contributing its own usage to that range.

For comparisons, read `member_work.analysis.model_quality` on rows with
`member_scope` and `included.model_quality` otherwise. The former follows
the same assigned requests as the comparison amount. The latter always
describes the original whole Runs, as do `included.metric_coverage` and
`included.model_evidence`. Both sample objects show `observed_requests`,
`eligible_requests`, `unattributed_requests`, `excluded` and `by_model`.
Each observed request has at most one exclusion, with missing or conflicting
identity checked first. Divide `succeeded` by `confirmed` within a model
only for a nonzero denominator. This is a request outcome sample. It cannot
establish task acceptance or the success rate of unseen requests. Confirmed
failures stay in the sample. All measured work, including unassigned and
unverified attempts, stays in the appropriate investment totals.

#### PR rework

The task and summary reports include `pr_rework`. Each synced PR counts once,
even without a linked Run. The task report selects PRs by their `task_id`; the
summary also includes unassigned PRs of the dataset.

| Field | Meaning |
| --- | --- |
| `zero_round_prs` | PRs with a recorded count of zero |
| `reworked_prs` | PRs with a positive count |
| `unknown_prs` | PRs whose count is `null` |
| `observed_rounds` | Sum of the known counts, or `null` (`n/a` in Compact, `unknown` in Pretty) if none is known. Without a synced PR, the text shows only that fact. |

For a rework rate over known outcomes, the denominator is
`zero_round_prs + reworked_prs`. The rate is undefined if this is zero.

#### Work item breakdown

`report breakdown` shows one distribution of a work item and compares the time
intervals of its Runs.

```sh
art --repo "$repo" --data-repo "$data" report breakdown "$task"
art --repo "$repo" --data-repo "$data" report breakdown "$task" --by status --compact
art --json --minify --repo "$repo" --data-repo "$data" report breakdown "$task" --by model
```

- `--by` takes `role` (the default), `harness`, `model`, `status`, `runtime`,
  `agent`, `reported-model` or `all`. The last option includes the additional
  execution distributions when their evidence is present.
- `--same-clock` states, for this query, that the Run timestamps are
  comparable. Give it only after you have verified that. It cannot resolve
  missing intervals or inconsistent measurements.
- Both text formats show every selected group and all distinct warning codes.
  The report holds no transcript. An agent key includes the owning Run ID.

**Runs.** `runs` counts the unique Runs of the work item. `shared_runs` count in
full here and in each linked work item, so deduplicate by Run ID before you
combine work items. `no_commit_runs` and `failed_or_cancelled_runs` can
overlap, and the latter includes aborts. A review without a commit still
contributes.

**Tokens.** `tokens` is exact input plus output under the coverage of the task
report. Cache and reasoning are already included. If the exact amount is
unknown, `observed_tokens` can give a proven lower bound, also when only one
side is known. Pretty marks a bound with `≥` and Compact with `observed_`. Null
means unknown; zero is a measured value.

**Distributions.** Each key under `by` is an independent distribution. Never add
dimensions.

- When exact, `attributed_tokens + unattributed_tokens = tokens`. Otherwise the
  exact split is null.
- The optional `observed_attributed_tokens` and `observed_unattributed_tokens`
  come from disjoint evidence. A difference of lower bounds cannot establish a
  remainder.
- `reason` explains a limit: `no_runs`, `tree_overlap`, `tree_scope`,
  `incomplete_evidence`, `snapshot_only` or `unattributed_records`.
- The optional `attributed_cost` and `unattributed_cost` apply the same rule to
  USD. ART subtracts exact amounts only when the task total and the assigned
  sum share one exact `cost_basis` that is not mixed, without tree overlap or
  missing usage. Otherwise lower bounds and `mixed` splits come directly from
  disjoint evidence.
- Pretty divides an exact group amount by the positive exact task total, which
  includes any unattributed share. Other shares show a dash.

**Groups** are sorted by key.

- Runtime and agent groups count bound measurements. Their keys are the
  engine ID and `<run_id>:<agent_ref>`, respectively. Independent input
  from another agent cannot be assigned by the Run's root declaration.
  Historical work without a binding contributes to the unassigned split.
  The role, harness and status distributions keep their Run-level meaning.
- Groups by role, harness or status count Runs and show the sum and the count
  of reported wall times. An uncovered Run without usage limits the token
  and cost totals of its own groups. Other groups can still have exact
  amounts. A missing outcome keeps a null key and leaves its
  tokens unattributed.
- `--by reported-model` groups a request by the unique provider model
  on its own receipt. `by.reported_model` partitions the original linked
  Run total. Missing and conflicting receipts contribute to the
  unattributed split. Check `member_work.analysis.by_reported_model`
  for corrected membership and separate unknown and conflicting amounts.
  The native model label cannot fill a missing report.
- Model groups count direct records by canonical model, effective effort and
  kind. Only requests that name a model and turn records support assignment; the
  labels of snapshots and summaries carry no token claim. Two snapshots of 9,000
  and 1,000 can give an exact 90%/10% split by role and leave all 10,000
  unattributed by model. ART never allocates Run wall time to models.
- Deltas of independent subagent requests count toward the work item and can
  prove `observed_unattributed_tokens` (`tree_scope`). A tree summary that may
  cover a child still requires an overlap check.

**Rework and retry.** `pr_rework` keeps the PR counts and observed rounds of
[PR rework](#pr-rework), even without Runs. Check the origin of historical zero
counts before you interpret them. Complete attribution remains unproven, so
`pr_rework.rework_tokens`, `pr_rework.rework_wall_ms`, `retry_tokens` and
`retry_wall_ms` stay null. `rework_retry_evidence` states what the
[links](#repair-and-retry-evidence) of the work item show:

| `rework_retry_evidence` | Meaning |
| --- | --- |
| `no_links_in_run_details` | The work item has no link record. |
| `no_active_links` | Every link is revoked. |
| `stale_selection` | A link selects evidence that is missing or changed, even if other links are measured. |
| `linked_subtotals` | `linked` holds subtotals of the named scopes. |
| `unmeasured_links` | The links state intent without a measured amount. |

**Time.**

| Field under `timing` | Meaning, in milliseconds unless noted |
| --- | --- |
| `reported_wall_ms`, `wall_records` | Sum of the reported wall times and number of reports. The sum is null if there is none or it overflows. A partial sum covers only those reports. |
| `clock` | `single_run`, `caller_confirmed`, `unverified` or `not_applicable`. |
| `union_ms`, `span_ms` | Time covered by at least one Run, and latest end minus earliest start. |
| `parallel_ms`, `overlap_extra_ms` | Time with at least two Runs active, and sum of interval lengths minus the union. Three simultaneous Runs of 10 ms contribute 10 and 20. |
| `gap_ms` | Span minus union. It does not say who was waiting. |
| `unavailable_reason`, optional `conflicts` | An invalid timeline leaves all five interval metrics null. Each wall conflict names the Run, the reported value and the duration from its timestamps. |

The reasons include `no_runs`, `missing_interval`, `invalid_interval`,
`wall_mismatch`, `overflow` and `clock_unverified`. Half-open intervals can
touch, and intervals of zero length are valid. The intervals include waits and
may overlap tool, request, CI and human activity. Overlap does not measure time
saved, and the intervals establish neither delivery time nor acceptance.

**Results.** A valid empty selection succeeds with empty groups and unknown
amounts. Give each option once. Invalid arguments exit with code `2` before any
data is loaded; configuration, cache and query failures exit with code `1`.
Diagnostics on stderr are redacted and stdout stays empty. For all warnings, use
`report task` with `--json`. For the direct and tree evidence behind a group,
use [Run details](#run-details-within-a-work-item).

#### Repair and retry evidence

Links record that a Run, or some of its requests, repaired a reviewed change or
retried an earlier Run. Ordinary Runs need none.

A verified review, a retry and an acceptance decision are separate claims.
Record them only with permission, and do not infer them from a role, a failed
Run, commit mappings, a merge, nearby timestamps or a shared work item. ART
verifies local identities, scope and consistency offline. Whoever supplies a
source ID must independently verify what that source says.

```sh
art --repo "$repo" --data-repo "$data" report links "$task"
art --repo "$repo" --data-repo "$data" --json --minify report links "$task" --run "$run"
art --repo "$repo" --data-repo "$data" --json sync links --file batch.json --dry-run
art --repo "$repo" --data-repo "$data" sync links --file batch.json --expect "$preview"
art --repo "$repo" --data-repo "$data" report breakdown "$task" --compact
```

A dry run writes no data or cache and reports a `preview` digest. Pass its exact
value to `--expect`; if the result has changed since, the write fails with
`preview_changed`. A direct write without `--expect` is also possible. The batch
is a regular local JSON file of up to 8 MiB. Keep it outside the data
repository.

This synthetic batch links an entire repair Run to the first verified revision
round on PR 7. Replace the identities with locally verified ones. The data
repository must already declare the dataset, contain the ended Run with this
work item, and hold a PR record that links it to the same work item.

```json
{
  "schema_version": 1,
  "repo": "demo",
  "task_id": "gh:example/widget#42",
  "links": [{
    "id": "101",
    "kind": "repair",
    "run": "run_01m9t077rddcfmcdtb0r000003",
    "source": {"kind":"github_review","pr":7,"round":1,"id":"7001"},
    "scope": {"kind":"run"}
  }],
  "decisions": [{
    "link_id": "101",
    "source": {"kind":"check_run","id":"8012"},
    "result": "accepted"
  }]
}
```

**IDs.** Link and evidence IDs are positive decimal strings of at most 19
digits without leading zeros. Assign a stable link ID within the work item.
Source IDs refer to records that can be checked independently within their
source and project. A batch holds no URLs, free text, paths, raw messages or
usage that you wrote yourself.

**Sources.**

| Link | `source` | Rules |
| --- | --- | --- |
| `repair` after a PR review | `{"kind":"github_review","pr":7,"round":1,"id":"7001"}` | Needs a positive PR number and a verified positive round. |
| `repair` after an independent review without a PR | `{"kind":"independent_review","run":"<review-run>","id":"7002"}` | Needs a different, ended review Run on the work item. Adds no PR round. |
| `retry` | `{"kind":"local_record","id":"1002"}` | Requires `previous_run` on the same work item. Needs no PR. The predecessor may be one of several attempts, and keeps its own status and cost. Self references and cycles, also across batches, fail. |

- Across all work items of the dataset, active links with the same review ID
  must name the same PR and round (`review_conflict`). Revoke an incorrect
  binding before or alongside its correction. If a Git merge brings conflicting
  claims together, batches of revocations alone can retire them one work item at
  a time. Validation and rebuild fail until all conflicts are cleared.
- An unknown rework total of a PR stays unknown, even with one verified link. A
  known total must cover the round. First correct historical default zeros from
  evidence.
- `decisions` can follow later. Each binds one link to a `check_run` or
  `local_record` and an `accepted` or `rejected` result. Conflicting results for
  the same source and link fail. Different sources can disagree, which is
  reported as `conflict`. No decision means `unknown`. A decision changes
  neither measured effort nor the acceptance status of the work item.

**Scope.**

| `scope` | Use |
| --- | --- |
| `{"kind":"run"}` | The whole Run belongs to the claim. |
| `{"kind":"requests","refs":["q_…"]}` | A part of a mixed Run: only requests that you verified independently. |
| `{"kind":"unmeasured"}` | The intent is known, but the boundary is not. |

Leave the link out entirely when the intent is uncertain.

To select requests, query `report links` with the full `--run` ID and copy
complete `reference` values. Only that view returns the candidate records and
expands selected references; its subtotal still covers the entire work item. A
null reference with a reason marks an ineligible record. ART requires an
individually named direct delta request with an exact token total. Turn records,
cumulative snapshots, summaries and tree records cannot be split, even when an
adjacent difference is known.

**Reading the result.** A breakdown omits `linked` when the work item has no
link record. Otherwise it holds `repair`, `retry`, `both` (the intersection) and
`union` (deduplicated), since one request can belong to both.

- `tokens` or `wall_ms` is exact for the named scope only. When only a lower
  bound is proven, `observed_tokens` or `observed_wall_ms` holds it instead.
  Missing evidence stays null.
- A proven empty intersection has zero tokens; an absent category has unknown
  tokens.
- Check `reasons`, `unmeasured_links` and `stale`. Shared Runs and tree
  summaries cannot be charged as exclusive direct work.
- A complete selection of known requests does not establish that a transcript
  is exhaustive. Selecting 200 + 150 tokens as repair and 150 + 250 as retry
  proves 600 unique tokens. If the transcript can omit calls, selecting that
  whole Run proves only a floor of 600.
- Cumulative time counts once per distinct whole Run with consistent times.
  Request latency, token proportions and gaps never allocate Run duration.
- `union_ms` is the time covered by trusted intervals. For several Runs, both
  `report links` and `report breakdown` need `--same-clock`. Two nested Runs of
  80 and 60 seconds can accumulate 140 seconds while covering 80.
- None of these subtotals increases the total of the work item. `report compare`
  does not sum linked amounts across work items. Its `task_links_not_aggregated`
  includes revoked history; use `report links` to see which links are active.

**Correction.** A batch appends normalized claims to
`tasks/<thousand-bucket>/links-<number>.json`. Repeating identical facts changes
nothing. Mismatched IDs, source conflicts or missing references reject the
whole batch. ART replaces no claim silently and publishes nothing by itself.

- ART binds the selected evidence when it writes. Unrelated requests do not
  change a partial binding. A missing or changed selected record makes a claim
  stale: reports withhold its amount, and validation, `sync rebuild` and
  publication reject it until it is resolved.
- To retire a claim, submit `revocations` with a `link_id` and its exact
  `binding` from the JSON of `report links`, under the same dataset and work
  item headers. Give the correction a new ID. The old record and its decisions
  stay auditable.
- Do not include ART-generated bindings in new links.

**Sharing.** Upgrade readers, validators and publishers before you share the
first link file, because older versions can reject or skip it. No backfill is
required. Review `publish --task … --dry-run` for the `links` file and every
affected Run; `publish --run` selects no links. Permission to save locally does
not include permission to publish.

For reproducible synthetic cases, run
`cargo test --test cli_workflow reports::links` and
`cargo test --test publish task_links` in the source tree.

#### Comparing work items

Use `report compare` when a project has a frozen cohort and independent
acceptance evidence. The [example manifest](../examples/cohort.json) pairs with
the public sample. Its single synthetic item is an accepted delivery with
incomplete token coverage. Run these commands from the repository root:

```sh
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json --compact
art --json --minify --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
```

The query takes one local UTF-8 JSON file of up to 8 MiB. It reads the same
records and loads the same disposable cache as `report task`, so review the
cache path first, including any configured default. It never writes to the data
repository, imports the manifest, resolves its references or contacts GitHub,
and it needs no integration with an acceptance system.

Freeze all source files at the declared cutoff, including PR records and
counter context. ART checks the available timestamps, including both
ends of native tool results. A start before entry can put the Run
outside the cohort. A start or end at or after the exclusive cutoff
invalidates the snapshot. ART relies on you for the
identity of the snapshot, undated facts, completeness and the independence of
the review. A label cannot prove that a changing checkout matches a historical
snapshot.

**Manifest v1.** Use the example as a template. Start with the complete planned
intake, including work items that have no Run, commit, PR or successful
attempt. Choose one task family and difficulty before you inspect results. The
project supplies the labels and the evidence from an external evaluation.

Identifiers are opaque: 1 to 96 ASCII letters, digits, dots, underscores or
hyphens, without `..`. Harness and model IDs can have components separated by
slashes, up to 160 bytes in total. Keep private review text and personal data
out of the file and the identifiers. All times are nonnegative Unix
milliseconds.

| Field | Meaning |
| --- | --- |
| `schema_version` | Integer 1. Unknown or duplicate fields are errors. |
| `scope` | `dataset`, which matches the selected repository key, `study`, `snapshot`, `task_family`, `difficulty` and an optional common delivery `clock`. The intake window is `[start_ms, end_exclusive_ms)`. The observation period ends just before `cutoff_ms`, which is at or after the end of the intake window. |
| `groups[]` | A unique plan `id` (`all` is reserved), `acceptance_rule`, `token_basis` and a nonempty `strategy` of role assignments. A group can name a `permissions` label. Each assignment names a `role` and optionally `harness`, `runtime_id`, `model`, `model_layer` and `effort`. Keep tokenizer, caching and counting conventions fixed within one token basis. |
| `members[]` | A unique canonical work item `task_id` in the GitHub repository that the dataset declares, its `group`, `entry_ms` inside the intake window and an optional verified `start_ms`. The start lies between the entry and the first known decision. |
| `members[].outcome` | `accepted` or `abandoned` requires `decision_ref` and `outcome_ms`. `open` requires a `decision_ref` that confirms work still in progress at the cutoff, and takes no `outcome_ms`. Otherwise use `unknown` with neither. |
| `members[].first` | The first independent decision under the rule of the group. `pass` and `changes` need `first_ref` and `first_at_ms`. A verified `not_submitted` requires only `first_ref`. Use `unknown` with neither when evidence is missing. |

Use null or leave out a missing optional field. Decision times lie between the
entry (inclusive) and the cutoff (exclusive), in chronological order. An
accepted member cannot be `not_submitted`. An open or abandoned member cannot
have a passing first decision under this contract. A Run status, merge, closure
of the work item or PR round count alone is no independent verdict.

**Plan and observation.** Each row describes the plan assigned in advance.

- In JSON, `observed` pairs Run roles and harnesses with direct model, effort
  and measurement evidence. A Run with only tree records keeps its role and
  harness with null measurement fields.
- `tree_observed`, when present, lists the models, efforts and kinds recorded
  within a tree. Even an individual tree request leaves the executing role and
  harness unknown.
- Only conflicts in `observed` trigger `plan_deviation`. Missing metadata cannot
  confirm compliance. A model named on a cumulative reading cannot claim all the
  work.

**Member comparison.** Freeze permissions, the acceptance rule, the
intake, the data and the cutoff together. The optional group label
`permissions` records the study design. It cannot attest to observed
privileges. A strategy entry can specify a registered `runtime_id` and,
with a model, a `model_layer` of `configured`, `requested` or
`provider_reported` (the member comparison default).

Inspect `member_work.plan_assessment.dimensions` for request counts,
token amounts and coverage. Read `role` from the member phase, `harness`
from verified launches, and `runtime` from execution evidence. Inspect
`effort` and all three model layers separately. `selected_layer` checks
the declared model layer. Only a complete assignment can match
`strategy`. A request that matches the engine of one assignment and the
model of another may deviate from both. Coverage divides known matches
and deviations by assessed requests. Unknowns and conflicts have their
own groups. Unspecified criteria add no observations. If there is no
planned assignment for the observed phase, record the role deviation
and check the other axes against all planned alternatives.

When `member_scope` appears, all groups use the same member policy for
the per-acceptance numerator, pricing and model outcome sample. A failed
request moved from one group to another moves its sample with its cost.
A shared request enters the union once. An item without Run evidence
prevents an exact rate. If a Run lacks both a usage reading and a
covering tree, the assigned subtotal can remain exact while the group
and union show lower bounds for tokens and USD per acceptance. Use
`member_work.total_tokens` and each rate's `lower_bound` flag to tell
them apart. Mixed token bases suppress aggregate token amounts without
discarding independently priced USD evidence.
Review `member_work.boundary`,
unassigned work and `analysis.mixed_runtime` separately. The original
`included` and label comparisons remain available. Evidence appended
later can change current output states. It cannot change the manifest's
frozen `outcome` or `first` decision.

**Population.** `included` counts the union of Runs and applies the same counter
projection and tree coverage as `report task`. It includes failures,
cancellations, retries, work on abandoned items, work after acceptance and
before the cutoff, unfinished work and uncommitted reviews.

- A Run shared inside a group counts once.
- A Run with tree records and its descendants stay together for group
  assignment, even when their request deltas add.
- A Run or tree that spans groups enters `cross_group`, and the whole cohort
  once. It contributes to no exact group total.
- A component that touches another queue or predates the entry appears only as
  `outside` exposure.
- ART never prorates a Run.
- An empty child under a subtree summary does not by itself weaken that reading.
  Explicit usage gaps, overlapping descendant measurements and Runs without any
  covering evidence can still prevent an exact total.

**Tokens and cost per acceptance.** `per_accepted` keeps numerator and
denominator for the chosen population. It divides the member token amount
(or the whole included amount for a legacy study) by confirmed acceptances. With zero acceptances or unknown outcomes it is null. An
incomplete numerator can prove a lower bound for a known positive denominator.
`observed_tokens`, `lower_bound` and `≥` mark bounds. Without evidence the
amount is null.

- `per_accepted_cost` reports USD per acceptance when the included slice has a
  single `cost_basis`. With `cost_basis = "mixed"`, `cost_by_basis` holds
  separate totals, and the top-level `estimated_cost_usd` and
  `observed_estimated_cost_usd` stay `null`.
- Warnings name what prevents a comparison: `cost_basis_mismatch` for mixed
  bases, `pricelist_version_mismatch` when pricelist versions differ, and
  `pricelist_entry_mismatch` with `pricelist_mismatches` when the same canonical
  model uses different `(effective_date, tier)` entries.
- Cost is independent of `token_basis_mismatch`: with mixed token bases, ART
  still aggregates the USD evidence of `all.included`, `per_accepted_cost`,
  `cross_group` and `outside`. Compact shows
  `total_usd=<...> observed_usd=<...>`.
- `unavailable` lists `["repair_time", "retry_time", "human_intervention"]`.

An open cohort describes progress at the cutoff. Do not compare final
efficiency while outcomes can still change.

**First decisions and rounds.** The independent first-pass fraction is
`first_passed / first_known`. A failed first decision followed by abandonment
stays in the denominator. Check `not_submitted` and `first_unknown` separately.
PR rounds count each repository and PR number once, with distinct counts for
unknown rounds, zero rounds and no PRs.

**Slices.** The failed or cancelled, abandoned-only and no-commit review slices
use direct records of included Runs and may overlap. Abandoned-only requires
that every linked item is abandoned. A slice without Runs has no measured
amount. Without explicit links, even Run details cannot establish retry or
repair costs.

**Delivery.** Delivery measures accepted work from the verified start to
acceptance, and needs `scope.clock`. `delivery_ms` holds the measured subset in
ascending order. P50 and P90 use the observation at one-based rank
`ceil(n × p)` and require that all accepted items are timed and every outcome is
known. Run wall time and the span of a work item measure different intervals.
Report throughput, fees and human intervention separately when external
evidence supports them.

**Comparability.** Compare only like populations. Different token bases suppress
combined token amounts. Different acceptance rules suppress combined rates and
delivery distributions. Counts remain descriptive. `different_follow_up` marks
unequal empirical distributions of the time from entry to cutoff. Check
warnings, observation length, coverage and sample size before you draw
conclusions. The report assigns no score or causal effect.

**Results.** A valid empty or incomplete cohort exits with code `0`. Invalid
arguments (`invalid_arguments`), a missing dataset declaration
(`undeclared_dataset`) and invalid manifest content (`invalid_cohort`) exit with
code `2` before the cache is opened. Read, source snapshot, projection and cache
failures exit with code `1`. Errors on stderr are redacted. The text formats
keep all plans and show gaps. To inspect a link, use the original manifest and
`report breakdown` or `report runs` of the work item against the same frozen
source.

**Offline check.** Run `cargo test --test cli_workflow reports::compare` in the
source tree. The synthetic fixture has three plans with 12 items, 9 of them
accepted, 22 distinct Runs and 54,900 tokens, 18,300 of them on unsuccessful
attempts:

| Plan | Median delivery | Tokens per acceptance | Observed rework rounds |
| --- | --- | --- | --- |
| A | 360 min | 6,000 | 1 |
| B | 240 min | 7,200 | 1 |
| C | 420 min | 5,100 | 2 |

Adding 3,600 cancelled tokens raises A to 7,200. A separate shared review of
900 tokens raises the overall numerator once and leaves A and B with lower
bounds. The differences illustrate tradeoffs and say nothing about the
performance of any actual model.

#### Run details within a work item

Run rows include a `timing` object. Look at each clock separately.

- `registered_at_ms`, `closed_at_ms` and `registration_elapsed_ms` describe
  the administrative interval. Original lifecycle fields stay available.
- `observed_requests` counts distinct direct requests in the usage
  projection. `timed_requests` counts those with usable source timestamps.
  This includes individual Claude Code transcript requests marked
  `run_self`. A Codex Desktop metadata revision updates one request.
  The Codex process meter counts named native requests after reconciliation
  on both incremental import and rebuild. Without a source timestamp a
  request contributes only to `observed_requests`.
  Summaries, cumulative snapshots, turn totals and descendant records do
  not add observations. `first_observed_at_ms` and `last_observed_at_ms` bound
  available source evidence. `observation_span_ms` needs at least two timed
  requests on one source clock. A single early event has no diagnostic.
  Check `all_observed_requests_before_registration` and `base_matches_output`
  against the original receipts. Neither code reassigns work.
- `work_started_at_ms` and `work_ended_at_ms` are independent attestations.
  Only a pair supplies `work_elapsed_ms`. For a retrospective registration
  `wall_time_ms` stays unknown so administrative time cannot become work.
- Consult `metric_coverage.tool_active_time_ms` for the union of proved
  tool intervals within each Run. Check `state` before using a value.
  For delivery, consult the cohort's `delivery_ms` with its acceptance
  evidence and declared clock. Waiting and parallel work preclude inferring
  active effort from a span.
- `timing.registration` records the original disposition, predecessor
  and evidence anchors or the retrospective source interval. The
  [member history](#member-attribution-and-corrections) retains later
  phase changes. A reviewer's repair stays in the same Run when the
  executor continues. Attribute only the proved repair members.

`report runs` returns every selected Run of a work item with its evidence. For
one known Run, use its full ID. To investigate, select the same failures as the
task report or the same coverage gaps as Doctor.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report runs "$task" --run "$run"
art --repo "$repo" --data-repo "$data" report runs "$task" --failed-or-cancelled
art --repo "$repo" --data-repo "$data" report runs "$task" --incomplete --compact
art --json --repo "$repo" --data-repo "$data" report runs "$task" --unmeasured
```

| Selector | Runs |
| --- | --- |
| `--run <RUN_ID>` | The Run with this complete canonical ID within the work item |
| `--failed-or-cancelled` | Failed, cancelled and aborted Runs |
| `--incomplete` | Runs whose effective coverage is not complete, including unknown coverage and gaps without a reason |
| `--unmeasured` | Runs whose usage nothing states, which add `unmeasured_run` to the totals of the work item. This includes Runs that declared `complete`, which `--incomplete` leaves out. |

Give at least one selector, and each option at most once, even across
subcommand boundaries. Several selectors select the intersection. For a single
exact status, use `run list --task "$task" --status failed`.

All formats return every match in Run ID order. JSON has four top-level fields:
`task_id`, `total_runs`, the number of its Runs before filtering,
`matched_runs`, the length of `runs`, and `runs`. An absent ID and the ID of a
Run outside this work item give the same empty result with exit code `0`, and
neither triggers a broader query. An invalid selector or format exits with code
`2`; configuration, cache and load errors exit with code `1`. Errors leave
stdout empty, and their text on stderr is redacted.

Each row has a `measurement` with the
[states of the readiness report](#check-before-the-end). An ancestor counts
only if it links the queried work item. A row
keeps the nine fields of `runs[]` in the task report and adds the
harness, start and end times and
[per-Run evidence](architecture.md#run-detail-queries). Shared Runs count whole
and list their original work items.

- Within `direct` and the optional `tree_records`, `tokens.exact` holds proven
  values and `tokens.observed` lower bounds. The latter is absent if identical.
  Pretty marks a lower bound with `≥` and Compact with an `observed_` prefix.
  Missing values stay unknown.
- Model groups distinguish requests from turn records, snapshots and summaries.
  A model name on a snapshot alone cannot establish the token use of that model.
- `tree_records` includes individual subagent requests and summaries that may
  overlap descendants.

For totals of the work item, all warnings or a single complete snapshot, use
`report task` with `--json` from the start.

### Work items

A work item is a GitHub issue, or a pull request without one. Its ID, which the
CLI calls a Task ID, is `gh:<owner>/<repo>#<number>`: an owner and repository
name as GitHub spells them and a positive number without leading zeros, for
example `gh:illusion-tech/laneflow#1742`.

A Run links each of its work items once, with `run start --task`,
`run link-task`, `run restore --task` or the receipt for `run handoff` or
`run backfill`. An ended Run links at least one.
One Run may link several work items that were worked on together. `report task`
then counts it whole under each of them.

A dataset, the repository key under `data/v1/repos`, records the work items of
one repository, which the data repository declares in `data/v1/datasets.json`:

```json
{
  "schema_version": 1,
  "datasets": {
    "laneflow": { "work_items": "gh:illusion-tech/laneflow" }
  }
}
```

A key is the directory name of the dataset as written, and other fields are
refused. Only a declared dataset takes records. Every write needs the
declaration, with or without a work item, so a data repository holds it before
the first Run starts. Every writer and `art validate` apply the same checks:

| Code | Meaning |
| --- | --- |
| `invalid_work_item` | The work item is not `gh:<owner>/<repo>#<number>`. |
| `work_item_elsewhere` | The work item belongs to another repository than the one declared for the dataset. |
| `dataset_undeclared` | The dataset holds records, or a write targets it, but the declaration names no repository for it. Validation reports it once per dataset. |
| `invalid_datasets` | The declaration cannot be read as above. |
| `run_without_work_item` | An ended Run links no work item. |
| `work_item_after_end` | A work item is linked after the end of the Run. |

The declaration belongs to the maintainers of the data repository. ART writes
records, never the declaration, and `validate --base` reports any change to it
(`datasets_changed`).

## 5. Exit code contract

| Exit code | Meaning | Typical causes |
| --- | --- | --- |
| `0` | The command completed. | Check coverage, mapping and validation counts separately. A data repository without `data/v1` can pass with zero files. |
| `1` | Runtime error | No data repository or active Run, unreadable input, a Git or SQLite error, a `validate --base` revision that names no commit, a rejected push or a `gh` failure in `publish` |
| `2` | Validation failure or argument parsing error | An invalid ID or option value, conflicting events, a redaction violation, a published record rewritten or removed against `validate --base` or `publish`, or a Run that is not ready to publish |

### JSON streams and failures

Read the exit status and keep the two streams separate. In JSON mode, ART
writes each warning as one stderr object with `diagnostic_version` and
`warning`. On failure the last diagnostic line is a single JSON object,
even after earlier warnings. `--quiet` preserves JSON receipts. Explicit help
and version flags still request text. Use `art --json version` for version data.

| Invocation in JSON mode | stdout | stderr |
| --- | --- | --- |
| Successful command unless listed below | One command-specific object, possibly pretty-printed | Optional warnings |
| Successful `run list` | One array | Optional warnings |
| `copilot watch` | Zero or more completed import receipts, one per line, including before a later failure | Warnings and, on failure, a final diagnostic |
| Invalid arguments | Empty | A parse diagnostic |
| Failed `validate` or `ingest inspect` with completed checks | The existing detailed check result when available | A diagnostic with `stdout: "receipt"` when present |
| Other failures, including partial writes | Empty | A diagnostic with known receipt fields, including registry, source, selection, finalization and publication details where applicable |

Success shapes are unchanged. Some omit `ok`. In particular, an ended Run
with partial measurement coverage can be a successful command. Check its
coverage separately. Keep diagnostic text and local receipts private.

Every failure has `diagnostic_version: 1`, `ok: false`, `kind`, `phase`
(`parse` or `execute`), `code`, `retry`, `outcome`, `steps` and the historical
`error` text. Use the machine fields to branch. Parsing retains exit `2`
and `kind: "validation"` with codes such as `missing_argument`,
`argument_conflict` and `invalid_value`. An idle `run end` exits `1` with
`no_active_run`. A Run without a linked work item exits `2` with
`run_without_work_item`. A failed dataset check retains the validation
receipt and can also list recognized `violation_codes`, including baseline
changes such as `run_record_rewritten` and `run_file_removed`.

For malformed selectors, `run restore` reports `invalid_run_id` (including
an invalid parent) or `invalid_year_month`. An invalid `run list --task`
reports `invalid_work_item`. When the selected record is missing, `run end`
and `run readiness` report `run_not_found`. Check the dataset, ID and month.
An existing lock refusal keeps its own code. Source checks can return
specific reasons such as `unsupported_mcode_log`, `unsupported_session_events`
or `missing_source_anchor`. A missing hosted selection reports
`unverified_host_selection`. An ambiguous Copilot archive reports
`copilot_ambiguous_session`. An unsupported event version returns
`unsupported_schema_version` both on append (validation, exit 2) and on
`sync rebuild` (runtime, exit 1). The [defer refusals](#defer-the-end)
also carry their rule in `code`.

| `retry` | Caller action | Example code |
| --- | --- | --- |
| `retry` | Retry the same operation within a bounded retry budget. | `preview_remote_read_failed` |
| `wait` | Wait for the condition to clear. Keep existing locks intact. | `lock_held` |
| `preview` | Obtain a fresh preview and review the new selection before confirming. | `stale_selection`, `publication_scope_changed`, `member_scope_changed` |
| `verify_target` | Reconcile the intended target and the completed steps before any further write. | `no_active_run`, `pr_lookup_failed` |
| `authorize` | Obtain the required authorization for that exact operation, or stop. | `merge_authorization_required` |
| `never` | Stop automatic retries. Correct the inputs or investigate locally. | `run_without_work_item`, `validation_failed`, `runtime_error` |

During publication, `run_not_ended` requires checking the selected Run and
`stale_selection` requires reviewing a fresh selection. Both occur before
the push. `merge_authorization_required` applies to the requested base.
If another base has an open PR with auto-merge enabled or in a merge queue,
`other_base_merge_pending` requires `verify_target`. Adding `--auto-merge`
cannot resolve that condition.

For member publication, `member_destination_mismatch` means that the push
targets differ from the reviewed fetch destination. `member_dataset_changed`
indicates a different work-item declaration on the baseline.
`missing_member_endpoint` indicates an absent related Run. These refusals
require `verify_target` and leave the push step at `not_started`. Check the
destination, declarations and required Runs before making a new preview.

A busy deferred or pending record lock returns `lock_held` and `wait` before
the end is written. After an end, a failed `run finalize` cleanup returns
`deferred_cleanup_failed`, `partial` and `verify_target`. The `run_end` step
is `completed` on the first write and `already_done` if the terminal record
was already present. A cleanup retry writes zero events.

`outcome` is `failed` for an ordinary failure, `partial` when a known step
has taken effect before a later failure, or `unknown` when a write needs
verification. Partial results can also contain unknown steps. Both partial
and unknown outcomes require `verify_target`. A named step may be
`not_started`, `completed`, `already_done`, `failed` or `unknown`. For a T3
batch, `steps.targets` gives the completed count, zero-based `failed_index`
and remaining `not_started` count.

For checkpointed imports, the intent precedes the Run write and the
checkpoint confirmation follows it. Inspect the steps for the affected Run.

| Failure | What ART can verify |
| --- | --- |
| Saving the intent | `steps.intent` is `failed` if the journal is unchanged, `completed` if the new intent is present, or `unknown` if neither is proven. Both later steps are `not_started`. |
| Writing Run records | The saved intent gives `partial` and `verify_target`. `steps.intent` is `completed`, `steps.records` is `failed` if the original bytes are intact or `unknown` otherwise, and `steps.checkpoint` is `not_started`. |
| Confirming the checkpoint | The outcome is `partial`. `steps.records` is `completed` or `already_done` and `steps.checkpoint` is `failed`. Counts include the committed Run and earlier targets. |

If the record step is unknown, ART omits the event and duplicate totals
for the batch. A missing count cannot establish zero writes.
A missing step or an empty object gives no assurance of rollback.
Stop automatic writes for an unknown version,
unrecognized guidance, or a missing or malformed diagnostic.
