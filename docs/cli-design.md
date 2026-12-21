# `art` CLI Design

This reference describes the CLI in this checkout. Builds of the same version
may differ: [`art version`](#build-origin) reports the commit a build comes
from. For a portable workflow, see the
[Agent Run Tracker Skill](../skills/agent-run-tracker/SKILL.md).

> **Contract Boundary**: The normative telemetry data contract (event schema, Run ID format, token normalization, deduplication semantics, and public redaction redlines) is currently maintained upstream in [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md). This document covers the `art` CLI product design and avoids duplicating the upstream contract.

## 1. Design Principles

1. **Short, memorable command name**: Package and repository are named `agent-run-tracker`; the installed CLI binary is **`art`** (`[[bin]] name = "art"`).
2. **Worktree-isolated state**: Multiple Git worktrees running parallel agents must never collide. Active run context lives inside `<git-dir>/art/active-run.json` (untracked by Git, automatically isolated per worktree).
3. **Human-first terminal output, script-first `--json`**: Every command supports global `--json` for structured machine consumption and `--quiet` for low-noise scripting.
4. **Fail closed on contract violations**: Invalid Run IDs, redaction violations, or schema mismatches abort writes and return a dedicated validation exit code (`2`).

## 2. Global Options & Configuration Precedence

```text
art [--lang <auto|en|zh-CN>] [--data-repo <PATH>] [--repo <NAME>] [--json] [--quiet] <COMMAND>
art --json --minify [--data-repo <PATH>] [--repo <NAME>] [--quiet] report <COMMAND>
```

### Display language

This checkout embeds English and Simplified Chinese in the executable.
Check `art --help` for the option on older installations.

```sh
art --lang zh-CN --help
art help report task
art report task --lang=en --help
art --lang auto --repo demo --data-repo examples/first-report report task 'gh:example/widget#42'
```

The first applicable choice wins, before user configuration is opened.

1. Specify `--lang VALUE` or `--lang=VALUE` once, including after a
   subcommand. The accepted values are exactly `en`, `zh-CN` and `auto`.
   A missing, unsupported or repeated value exits with status 2, including
   repetitions at different command levels. Scanning stops at `--`.
2. Without the option, use `ART_LANG=en` or `ART_LANG=zh-CN`. Empty, unknown
   and `auto` settings fall through. Explicit `--lang auto` skips this step.
3. Walk the system preference list in order. Ignore case and Unix locale
   encoding suffixes, and accept underscores as separators. `zh`, `zh-CN`,
   `zh-SG` and `zh-Hans` with or without a region select Simplified Chinese.
   Skip Traditional Chinese and unsupported tags. English tags select
   English. On Unix an effective `C` or `POSIX` locale, including `C.UTF-8`,
   selects English even when `LANGUAGE` is set. Check `LC_ALL`, `LC_MESSAGES`
   and `LANG` in that order for this override.
4. Fall back to English.

Help, Pretty reports, terminal messages and recovery hints use this choice.
Commands, flags, accepted values, paths, IDs and diagnostic codes keep their
spelling. Native tool errors and unrecognized library diagnostics retain
their source text. Redaction and evidence selection precede translation.
`--help` still displays help with `--json`. Compact lines, JSON (including
minified reports and error objects), bare IDs and version output are
independent of language. No language is written to config or telemetry.

#### Adding a language

Copy the four files under [locales/en](../locales/en) and translate full
messages, preserving IDs and named values. Use a grammatical selector
where the language needs one. Counts are formatted as exact integers
before interpolation. Register the catalog and system tags in
[src/i18n.rs](../src/i18n.rs), update the accepted CLI values and add the
locale to catalog, help and process tests. Help uses the full command path
and argument ID with a shared argument fallback. Keep a single clap tree.
Run `cargo test --locked --bin art` and
`cargo test --locked --test cli_workflow i18n::`. Check the live sample,
including terminal widths, untrusted data, warnings and unknown totals.

### Destination and configuration

The repository key selects a subdirectory within the data root. Neither the
Git remote nor the task ID sets these values. Resolution depends on the
command, with the highest priority listed first.

| Command | Destination |
| --- | --- |
| `run start`, `run list`, `sync`, `report`, writes with explicit `--run` | Global flags → nonempty `ART_DATA_REPO` / `ART_REPO` → user defaults. An unset repository key falls back to `laneflow`. A missing data root is an error. |
| `run link-commit`, imports and `run end` without `--run`, plus `run clear-ended` | Use the active pointer. Environment and user defaults do not override it. Conflicting destination or month flags are rejected. |
| `registry lookup`, `registry check`, `ingest capabilities` | Read the embedded registry and CLI capabilities. No data destination or session file is needed. |
| `ingest locate` | Read only the explicit local `--sessions-root`. No environment fallback, data repository, Git worktree or Run is needed. |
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

Releases before `v0.3.0` skip `ART_DATA_REPO` during validation. To select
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

<a id="registry"></a>
### Registry discovery and checks

`art registry lookup` and `art registry check` accept `--harness <VALUE>`,
`--model <VALUE>`, or both. They use the [bundled registries](registry.md)
without reading local settings or writing data. With `--json` the result
includes `registry_version` and only the requested fields. Each field
reports `input`, `valid` (exact ID), and `candidates`.

- For a harness lookup, `harness.adapters` maps **each returned ID**
  to a sorted list of unique adapter names. With `--harness Codex`,
  `openai/codex/desktop` maps to `["codex"]` and `openai/codex/web` maps
  to `[]`. No matching ID gives an empty object. Model results and strict
  checks omit this map. After verifying the entry point, use
  `art --json ingest capabilities --harness "$harness"` for full details.
- Lookup returns 0 even for an unknown value. Its `match` is `exact`,
  `hint`, `alias`, `short_name`, `case_variant`, `fragment` or `unknown`.
  An exact lookup includes the ID. Fragment search ignores ASCII case,
  returns up to ten IDs and includes `refine` when more match.
- Check reports only strict corrections. If either value fails, the JSON
  error on stderr includes the results for both fields. Success writes
  to stdout. Invalid declarations and usage errors exit 2. Failure to
  load a registry exits 1.
- `art registry pricelist [--model <VALUE>] [--date <YYYY-MM-DD>]` inspects the
  bundled public reference pricelist (`registry_version`, `pricelist_version`,
  `currency`, `unit`, per-model `effective_date` / `checked_at` timelines, and
  effective rate resolution for a UTC date). Invalid dates or unknown model
  filters exit 2.

## 3. Worktree Active Run Pointer

`art run start` finds the Git directory of the current worktree, as
`git rev-parse --is-inside-work-tree --git-dir` does, and writes
`<git-dir>/art/active-run.json`. Bare repositories and Git metadata
directories are rejected before any write. The layouts that `git init`,
`git clone` and `git worktree add` create are found in process. Git itself
is asked (`src/git_dir.rs`) when a discovery variable such as `GIT_DIR` or
`GIT_OBJECT_DIRECTORY` is set, the start passes through a symbolic link, the nearest `.git` is not a Git directory by Git's test, the repository
sets `core.worktree`, sets `core.bare` to anything but false, or includes
other configuration, declares a repository format version above 1 or an
extension other than `objectformat` (whether the Git on `PATH` supports it
is for Git to say), or the walk would cross a file system boundary.

On Unix, the Git directory and the shared directory of a linked worktree
may have non-UTF-8 names. ART preserves the path bytes in `.git` and
`commondir` files and in Git's output. In path files Git strips trailing
CR and LF bytes but keeps spaces. The Git directory locates the pointer
on disk. The data root stored in the pointer and paths returned in JSON
still have to be valid UTF-8.

- Stores `run_id`, `role`, `harness_id`, `harness_version`, `started_at_ms`, `year_month`, `repo`, and `data_repo`. The work items of the Run are records of its file, not of the pointer.
- Start creates the data root if needed, resolves links and `..`, and uses the resulting canonical path for both the JSONL and the pointer. Changing a link or removing the original working directory cannot redirect the active run. An optional `--data-repo` must still resolve to the saved directory.
- On Windows, start rejects drive-relative paths such as `C:records`. Use an absolute path or a relative path without a drive letter.
- Check `art --json run status` before and after starting. If a run is active, verify ownership and resume it or use a separate worktree. Never end an unrelated run to free the pointer.
- For saved-run imports and commit links, pass the original `--repo`, `--data-repo`, `--run` and `--year-month`. With explicit `--run`, the month defaults to the current UTC month.
- Codex CLI imports need `--execution-id`: one stable value per `exec` or `exec resume` output, reused whenever that output is replayed. Keep native session IDs private; only digests are published.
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

Releases before `v0.3.0` can silently record zero elapsed time on explicit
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
pointer. Releases before `v0.3.0` do not honor the worktree lock and can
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
in the saved Run file. It verifies the ID, role, harness, version and
start time. An open run, different pointer or ambiguous record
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

| Reference | Commands and options |
| --- | --- |
| [Setup and validation](#top-level-setup--validation) | `init`, `new-id`, `validate`, `version` |
| [`registry`](#registry) | `lookup`, `check`, `pricelist` |
| [`run`](#run-lifecycle-art-run) | `start`, `status`, `link-task`, `link-commit`, `end`, `defer`, `finalize`, `deferred`, `clear-ended`, `restore`, `list` |
| [`ingest`](#log-ingestion-art-ingest) | `capabilities`, `locate`, `inspect`, `codex`, `claude-code`, `claude-code-otel`, `antigravity`, `mcode`, `zcode`, `opencode` |
| [`sync`](#synchronization-art-sync) | `pr`, `task`, `rebuild` |
| [`report`](#reporting--diagnostics-art-report) | `task`, `summary`, `doctor` |
| [`publish`](#publication-art-publish) | Use `--via pr` or `--via push` |

### Top-Level Setup & Validation

- `art init --data-repo <PATH> [--repo <NAME>] [--db <PATH>]` — replaces the selected user config. Omitted `--repo` defaults to `laneflow`. Explicit flags on other commands allow use without `init`.
- `art new-id` — generates `run_` followed by 26 lowercase Crockford Base32 digits.
  The ULID encodes a 48-bit UTC millisecond timestamp and 80 cryptographically
  random bits. A first digit above `7` would exceed 128 bits and is rejected.
- `art validate [DATA_REPO] [--base <REV>]` — validates all JSONL/JSON records under the target data repository for schema compliance, Run ID syntax, redaction rules, global `ingest_event_id` uniqueness, a registered harness in each Run's `run_started` (`unregistered_harness`, [Harness and Model Registries](registry.md)), and the work items of each dataset ([Work items](#work-items)).
  - `--base <REV>` then compares the data repository with the Git commit that `<REV>` names, the append-only rule of [Run files](architecture.md#61-principles) where a data repository receives commits. Every Run file under `data/v1` that the commit holds must still be at its path and begin with the records the commit held (`run_record_rewritten`, `run_file_removed`); every PR or task record it holds must still be at its path (`record_file_removed`), while its content may change, since `sync pr` and `sync task` rewrite records in place. The declaration of the datasets decides what the data repository accepts, so adding, editing or removing `data/v1/datasets.json` is no appended data (`datasets_changed`); the same content with other line ends is unchanged. Files the commit does not hold are subject to the full validation only.
  - Work item link files retain every normalized claim, decision and revocation held by the base. Loss or replacement of a fact fails with `link_record_rewritten`. For an in-repository task archive, Git must still track the file at its original path and the task directory must still reach that archive. Removing the file or detaching its entry fails with `record_file_removed`.
  - The working tree is compared through the index, as `git diff-index` does, so a check before committing sees what would be committed: a file left on disk but no longer tracked counts as removed. The baseline content is read as a checkout writes it (`git cat-file --filters`), so content filters apply to both sides. Line ends are compared as records are read: the CR before an LF belongs to no record, so a file that the writer extends with LF after a CRLF checkout, or whose line ends Git converted, still holds its records, while a changed or removed record fails in either line end. Only regular files whose names end in `.jsonl` or `.json` are held, as the full validation reads only those.
  - Violations are listed with the errors of the full validation and fail with exit code `2`; `--json` adds `base`, the full object name of the commit. A revision that names no commit, a data root outside a Git working tree or a Git failure is a runtime error with exit code `1`, never a pass. Data repository CI passes the base commit of the pull request or merge group.
- `art version` — reports the version, commit and source of this build; see [Build origin](#build-origin).

#### Build origin

`art --version` prints `art <VERSION> (<ORIGIN>)`, where the origin is one of:

- `0fc14f4 2026-12-18`: a build of that commit, with the UTC date of its
  committer time;
- `88cb9ef-dirty 2026-12-19`: a build of that commit whose build inputs
  differ from it;
- `crates.io`: a build of the Cargo package that Cargo downloaded from
  crates.io;
- `registry`: a build of a Cargo package that Cargo downloaded from another
  registry, such as a mirror that replaces crates.io or an alternate
  registry;
- `package`: a build of another Cargo package, such as one a local
  `cargo package` makes;
- `source unknown`: neither could be established.

`art version` prints that line followed by `key: value` lines, and
`art --json version` prints one object with the same fields:

| Field | Value |
| --- | --- |
| `version` | Version of the `agent-run-tracker` package. |
| `commit` | Full ID of the commit the build comes from, or `null`. |
| `commit_date` | UTC date (`YYYY-MM-DD`) of that commit's committer time, or `null`. |
| `dirty` | Whether a tracked build input differs from that commit, or `null`. |
| `source` | `git`, `crates_io`, `registry`, `package` or `unknown`. |
| `profile` | `release` or `debug`: the Cargo profile the build profile inherits from, not its own name. |
| `target` | Target triple of the build. |
| `rustc` | `rustc -V` of the compiler, or `null`. |
| `registry_version` | Version of the embedded registries. |

A package root holds `Cargo.toml.orig`, which `cargo package` writes.
Cargo unpacks a package it downloaded, and builds it, in
`registry/src/<INDEX>/agent-run-tracker-<VERSION>` in its home, where
`<INDEX>` names the host of the index it downloaded from. `source` is
`crates_io` for crates.io's own index (`index.crates.io-<HASH>`), `registry`
for any other index, and `package` for any other package root, such as
`target/package/` after a local `cargo package`. Another registry may serve
other files under the same name and version, and a mirror cannot be told
from one. The build records this itself, so copying a binary elsewhere does
not change it. Otherwise a `Cargo.toml` that a Git working tree tracks is `git` once the
commit, its date and the status could all be read; anything else is
`unknown`. `commit`, `commit_date` and `dirty` are `null` unless `source` is `git`.

The build inputs are `build.rs`, `Cargo.toml`, `Cargo.lock`,
`rust-toolchain.toml`, `src/`, `locales/` and `registry/`. `dirty` counts
their staged and unstaged changes against the commit and ignores untracked
files. Other files, such as documentation and tests, neither rebuild the
binary nor make it dirty. An incremental build records the values again
after an input, the index or the checked-out commit changes.

The values are self-reported. They tell a mistaken local build from a
pinned release; a modified source tree can still report anything. The
command needs no configuration, data repository or network, and the display
language changes neither form.

#### Pinned release

A data repository pins the release that checks it in `art-version.json` at
its data root: exactly one JSON object whose `schema_version` is the integer
`1`, whose `version` is `MAJOR.MINOR.PATCH` without leading zeros and whose
`commit` is the full lowercase ID of that release's commit, each field
appearing once. `art report doctor` and `art run start` read the file from
the default branch of the data repository's shared remote as last fetched,
`<REMOTE>/HEAD`, where the remote is `origin`, or the only remote when none
is named `origin`. They never read the working tree or guess a branch.
`art publish` reads the file from its baseline commit, once that is fixed
and before anything is pushed. Each compares this build with it:

| `status` | Meaning |
| --- | --- |
| `matched` | The pinned version, built from the pinned commit without changes (`source` `git`) or from the package that Cargo downloaded from crates.io (`crates_io`). |
| `mismatched` | Another version, another commit or changed build inputs: `reason` is `version`, `commit` or `dirty`. |
| `unconfirmed` | The match cannot be confirmed. `reason` is `source_unknown` for a build of unknown origin, `registry_unverified` for a `registry` build and `package_unverified` for a `package` build of the pinned version, `no_remote_head` when the remote has no `<REMOTE>/HEAD`, which `git remote set-head <REMOTE> --auto` sets, and `ambiguous_remote` when there are several remotes and none is `origin`. |
| `invalid` | The file breaks the rules; `reason` says how. |
| `absent` | Nothing to compare with: no remote (`no_remote`) or no file (`no_file`). |

The result, `art_pin`, also holds `remote`, the remote read by
`art report doctor` and `art run start`, `revision`, the data repository
commit read, `pinned` (`version`, `commit`), `local` (`version`, `source`,
`commit`, `dirty`, as [Build origin](#build-origin) defines them) and
`install`, a command that installs the pinned release when this build is
not it.
`art report doctor` always reports it. `art run start` and `art publish`
print a note on stderr, unless `--quiet`, before they write or push
anything, and add `art_pin` to their JSON, when it is `mismatched`,
`unconfirmed` or `invalid`; `art publish` keeps it in the report of a
failure after its push as well. The check refuses no command and never
downloads or replaces an executable.

### Run Lifecycle (`art run`)

- `art run start --harness <ID> [--role <ROLE>] [--harness-version <VER>] [--task <TASK_ID>]... [--parent <RUN_ID>] [--year-month <YYYY-MM>]`
  - Roles: `implementation`, `review`, `research`, `verification`, `triage`.
  - Requires an idle Git worktree. Records `run_started` with the current `HEAD` as `base_oid` when available, then one `task_linked` record for each distinct `--task`. Work items not known at the start are linked later with `run link-task`; the Run needs at least one before it ends.
  - Each `--task` is checked as in [Work items](#work-items) before anything is created; a malformed or foreign work item, or a dataset without a declaration, fails with exit code `2`.
  - `--harness` must be an ID that the harness registry holds exactly ([Harness and Model Registries](registry.md)). Anything else fails with exit code `2` and `unregistered_harness` before any write; case variants and hint targets are named as candidates, never accepted.
  - Reports a build that does not match the data repository's [pinned release](#pinned-release) before the Run is written; `--json` adds `art_pin`.
- `art run status` — displays the current worktree active run (or `{"active": null}` with `--json`). `task_ids` lists the work items its file links, or is `null` when the file cannot be read.
- `art run link-task --task <TASK_ID>... [--run <RUN_ID>] [--year-month <YYYY-MM>]`
  - Links work items to the active Run, or to the Run that `--run` names. Links are only added, never removed. A work item the Run already links is the same record and is skipped (`skipped_duplicates`); `task_ids` lists every work item of the Run afterwards.
  - An ended Run takes no new work item (`work_item_after_end`, exit code `2`).
- `art run link-commit [--oid <SHA>] [--role primary-author|contributing] [--pr <N>] [--run <RUN_ID>] [--year-month <YYYY-MM>]`
  - Defaults `--oid` to current `HEAD` and `--role` to `primary-author`.
  - Records the full OID of the commit, which `art sync pr` maps and the cache matches exactly. Git can only vouch for the object database it reads, and a clone or a fork shares a repository's history, its `base_oid` included, without being that repository. So `--oid` is resolved only in a worktree of the repository where the Run is active: the one whose active pointer names it, or, with `--run`, a linked worktree that shares its Git directory, in either direction, holding a pointer to the same target, that is the same Run, dataset, month and data repository. The target's Run file must hold its `run_started` and no `run_ended`, read again under the write lock, since `run end --run` keeps the pointer and a pointer vouches for its own data repository only; and none of `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_OBJECT_DIRECTORY` or `GIT_ALTERNATE_OBJECT_DIRECTORIES` may be set, since Git would then read objects that the Git directories holding the pointers do not show. There `--oid` is resolved with `git rev-parse --verify <OID>^{commit}`, full or abbreviated, in either object format: a SHA-256 repository reads 40 digits as an abbreviation. It fails with exit code `2` when no commit of the repository has that name (`unknown_commit`) and when an abbreviation names more than one commit (`ambiguous_oid`). A ref spelled like the abbreviation takes precedence in Git; a commit that does not start with the given digits counts as no commit.
  - Anywhere else nothing can expand an abbreviation: only a full SHA-1 (40) or SHA-256 (64) hexadecimal OID is accepted, recorded in lowercase as given. An abbreviation fails with exit code `2`, as `abbreviated_oid_outside_repository` outside a Git repository or where `git` cannot run, and as `abbreviated_oid_unconfirmed_repository` in any other repository: another clone or a fork, even one whose remote names the target repository, any repository once the Run has ended, even where its pointer stays, for a Run that is active nowhere, or for another data repository of the dataset, such as one that does not hold the Run yet, and any repository while one of those variables is set. Anything other than 4 to 64 hexadecimal digits fails with `invalid_oid`. A refused `--oid` writes nothing.
- `art run end --status <STATUS> [--completeness <LEVEL>] [--gap-reason <TEXT>] [--known-wait-ms <MS>] [--run <RUN_ID>] [--year-month <YYYY-MM>]`
  - Status can be `succeeded`, `failed`, `cancelled`, `aborted` or `incomplete`.
  - A Run that links no work item cannot end (`run_without_work_item`, exit code `2`); link one with `run link-task` and end again.
  - Completeness can be `complete` (the default even without an import), `partial` or `unknown`. Supply a non-sensitive gap reason for missing data.
  - A new end is checked against the pending records of this worktree (`art ingest claude-code` below) while the Run's file is locked, so no import of the Run commits between the check and the end. Exit code `2` refuses it, and the Run stays open, when a file or range holds pending units or a record that is unconfirmed or stale, unless the end is `--completeness partial` with `missing_response_records` among its reasons (`pending_units_at_end`). A middle gap that ART knows of is never left out of a `complete` Run.
  - The gap reason `uncollected_tail` declares that only the tail of the session was not collected: the request that ran the import in its own session, and any request after it until the Run ends. It is checked against those records, never taken on the caller's word, and the Run fails to end with exit code `2` unless it is declared with `--completeness partial` (`uncollected_tail_not_partial`, checked first and even outside a Git working tree), this worktree recorded an import into the Run (`uncollected_tail_unrecorded`), every record is confirmed for the file's current content (`uncollected_tail_unconfirmed`; import those ranges again), some file and range was left with something pending (`uncollected_tail_nothing_pending`), and in every file and range everything pending is the tail of its file (`uncollected_tail_not_tail`; declare `missing_response_records` then). Only the Claude Code transcript reader can report a tail; the last import of each file and range counts. `run_ended` records it as `missing_response_records,uncollected_tail`, adding the first reason when it is not declared, so a release that does not know the tail still reads the Run as missing usage.
  - `run_ended` records how the Run ended, never its usage or cost. Tokens and the estimated cost come from `art report task <TASK_ID>`, which adds them up from the records of the Task's Runs each time it is built; `report summary` gives cross-task counts and the model distribution, not tokens or cost.
- `art run defer --status <STATUS> [--gap-reason <TEXT>] [--known-wait-ms <MS>] [--until-ms <MS>]`
  - Defers the end of this worktree's active Run until its session stops writing: a Run that imports its own session cannot end as `complete` while the request that runs the import is in flight. It writes a deferred record and releases the pointer, so the worktree can start another Run. Only Runs that hold nothing but Claude Code transcript imports (`art ingest claude-code`) can be deferred: the transcript selects a range by where each unit starts, so a request started before the cutoff stays in the Run when its result comes later. The OTel log selects by completion and is not supported yet.
  - The record lives in the Git common directory of the repository, `<git-common-dir>/art/deferred/<RUN_ID>.json`, so every worktree of the repository reads it and it outlives the worktree that wrote it. It holds the Run's data repository, repository key and month, the given status and gap reason (an empty one declares none), the cutoff `until_ms` (`--until-ms`, by default the moment of deferring) and every file and range that the pending records of this worktree hold (`art ingest claude-code` below). Each range keeps its producer and source anchor and ends at the cutoff. The file must still begin with the content its import read, whose length and SHA-256 the pending record keeps (`deferred_source_changed` otherwise). That content must name its session: an empty read, or file history alone, begins any transcript and binds nothing (`deferred_source_unidentified`; import the file again once the session has written to it). The range is bound to the file by its length and SHA-256 at the deferral. The request that runs `defer` started before the cutoff and stays in the range; what the session does afterwards stays outside the Run. The record holds local paths and is never published; the pending records of the worktree move into it.
  - A cutoff cannot take back what the Run holds: it may not precede the start of a transcript unit already written into the Run, or, for a unit whose start is unknown, its end or recorded time (`deferred_until_before_written`). A request starts at its `api-request` record as the Run holds it, or else at the earliest first record of its message in the recorded files, whatever order they were imported in.
  - Running `defer` again after it stopped between saving the record and releasing the pointer completes the deferral with the saved record: the cutoff stays, and options that differ from the record fail with `deferred_record_conflict`.
  - Fails with exit code `2`, leaving the Run active, when the worktree recorded no import into the Run (`deferred_without_imports`), when the Run holds records of another source (`deferred_unsupported_source`), when it links no work item (`run_without_work_item`), when it has ended (`deferred_run_ended`), when `--until-ms` precedes the start of a recorded range (`deferred_until_before_since`), when a pending record names no producer or content read, as one written by an earlier version (`deferred_import_unbound`), or with the gap reason `uncollected_tail` (`deferred_uncollected_tail`).
- `art run finalize --run <RUN_ID> [--allow-partial]`
  - Closes a deferred Run once its session has stopped writing; running it states that the session has stopped. Under the lock of the deferred record and the Run's file lock, it reads every recorded range from its file, where it is, and parses it with `--finalize`, then writes all of them, each with its [coverage proofs](sources/claude_code_transcript.md#coverage-proof) as an import writes them, marked `cutoff` with the upper bound the range was imported with (`replaces_until_ms`, which the deferred record keeps as `imported_until_ms`). Imports of one file with different upper bounds that the cutoff closes to the same range are read once, and the range writes its proofs once for each of those bounds. A main transcript's proof at the cutoff states its session's compaction calls only from a log that still holds every call the Run's earlier proofs saw in it. When it could not, importing the transcript and the log into the ended Run with `--until-ms` at the cutoff, once the log is back, settles them. It writes them with the end, with the recorded status, in one transaction of the Run: either all of it is written or nothing. The data repository and repository key are the record's.
  - Each range is read only if its file still begins with the `source_len` bytes recorded: the file may have grown, but a replaced or truncated file, or another file at the same path, fails that range (`deferred_source_changed`).
  - The Run ends as `complete` only when every range is clean: nothing pending, and nothing that only `--finalize` publishes, without a terminal record (a message without one, an unanswered request that no later request passed, a tool without a result). With a declared gap reason it ends as `partial` with that reason instead.
  - When a range is not clean or fails, nothing is written and the Run stays open with its record: the command fails with exit code `2` (`finalize_incomplete`). `--allow-partial` writes the ranges that could be read, units without a terminal record included, and ends the Run as `partial` with `missing_response_records`.
  - Before the commit it checks that the Run holds no transcript unit that starts after the cutoff, a tool counting from the start of its request (`deferred_run_outside_cutoff`), and that no file changed or became unreadable since it was read (`finalize_unstable`: its session is still writing). Either leaves nothing written and the Run open, with or without `--allow-partial`. With `--json`, the one error object of a refusal also holds `run_id` and the `imports` below.
  - A Run that has already ended, from another repository's worktree for example, is not imported again: the record is removed and the command succeeds with `already_ended: true`. A missing record fails with `deferred_record_missing`, a damaged one or one that names another Run with `deferred_record_invalid`, a `--repo` other than the record's with `deferred_repo_mismatch`, and a `--data-repo` that resolves to another directory with `deferred_data_repo_mismatch`.
  - Only `finalize` imports into a deferred Run or ends it as `complete`. In a worktree of the same repository, `art ingest` into it fails with `deferred_run_import` until it has ended, and `art run end` or `art run clear-ended` takes the record's lock, ends a deferred Run only as `partial` or `unknown` (`deferred_run_needs_finalize`) and removes the record once the Run has ended. The record's lock is an operating-system file lock, released when its holder exits: a second `finalize`, or such an end, fails at once while another holds it, and a lock file left by a crash blocks nothing. The pointer lock and the Run file lock that `defer` and `finalize` also take stay as they are for every command.
  - It never publishes; a trigger that should publish runs `art publish` afterwards.
  - `--json` reports `completeness`, `gap_reason`, `already_ended`, the `events_written` and `events_skipped_duplicate` of the transaction and, for each range, `events`, `pending_requests`, `pending_tools`, `unterminated`, `events_written` and `events_skipped_duplicate`, or `error`.
- `art run deferred` lists the deferred records of the repository with `deferred_at_ms`, `waited_ms`, `status` and the number of `selections`; damaged records are listed apart.
- `art run clear-ended <RUN_ID>` — clear the matching pointer of a verified ended run in this worktree.
- `art run restore --run <RUN_ID> --year-month <YYYY-MM> --task <TASK_ID>... --role <ROLE> --harness <ID> --harness-version <VER> --started-at-ms <MS> --ended-at-ms <MS> --status <STATUS> [--parent <RUN_ID>] [--base-oid <SHA>] [--completeness <LEVEL>] [--gap-reason <TEXT>] [--known-wait-ms <MS>]`
  - Rebuilds an ended Run under its original identity, so a Run whose records ART no longer reads keeps the ID that commit trailers and PR records name when it is collected again (architecture section 6.7).
  - Creates the Run file and writes `run_started`, one `task_linked` record for each work item and `run_ended` with the given values in one transaction; the start and end record their own times as `recorded_at_ms`. It reads and writes no worktree pointer.
  - Fails with exit code `2` and writes nothing when `--harness` is not registered exactly (`unregistered_harness`), when the Run file exists, when a file of the same Run exists in another repository or month (`run_recorded_elsewhere`) or when the end precedes the start.
  - Requests, tools and commit links follow with `art ingest ... --run` and `art run link-commit --run`, as for any ended Run.
  - The gap reason is copied as given: `uncollected_tail` is checked by `art run end` only, so a restored Run carries it on the word of whoever restores it, which Doctor reads as recorded.
- `art run list [--task <TASK_ID>] [--status <STATUS>] [--db <PATH>]` — lists historical runs from a freshly built index. Each row carries the Run's `task_ids` and `shared`, true when it links more than one work item; `--task` selects the Runs that link that work item.

### Log Ingestion (`art ingest`)

```sh
art --json ingest capabilities --harness minimax/minimax-code/desktop
```

Use the exact registered ID of the main surface. This read-only command
needs no configuration, repository, installed harness, credentials or log.
It reports `art_version`, `registry_version`, `harness_id` and `supported`.
An unregistered ID exits 2 with strict candidates. A registered surface
without a matching source exits 0 with `supported: false` and empty
`sources`. A registry load error exits 1.

Each entry of `sources` names the adapter, source format, required flags
and inclusive range selectors. An empty `ranges` means the format has no
range selector. Read `guidance` for conditional requirements such as a
session anchor. Check the actual export before choosing a source. In
particular, choose one Claude Code export per session. OpenCode requires
access to the local session store even for a web or IDE surface.

`version_source` identifies an evidence field when available. An unknown
version can be omitted at Run start. Preview the same range using
`art ingest inspect <adapter>` and check the indicated `pending_fields`.
Each source has a separate `locate.supported` flag. If true, `locate.root`
describes the expected directory and `locate.required_args` lists the
query flags. The existing source-level `required_args` still describes
explicit file selection. Older releases without `locate` require `--file`.

#### Locating a session

```sh
art --json ingest locate --harness "$harness" --source "$source" \
  --sessions-root "$root" --source-anchor "$id"
```

Verify the surface and native ID independently. Authorize the complete
candidate search under one absolute local directory. Use the
[desktop layout table and private pipeline](../skills/agent-run-tracker/references/locating.md)
for MiniMax Code, Codex Desktop and Claude Code Desktop. The search runs
only on explicit request. It never selects by recency or infers a Run.

For Claude Code the result covers the main transcript only. Preview and
import subagent files and the separate
[compaction log](sources/claude_code_transcript.md#compaction-calls)
`<session>/subagents/model-calls/calls.jsonl.record` individually with
`--file`. The earliest observed engine for this log is 2.1.340.

| Exit | `status` | Meaning |
| --- | --- | --- |
| 0 | `unique`, `not_found`, `ambiguous` | Completed the layout search. Check `match_count` (1, 0 or more than 1 respectively) and `search_complete`. |
| 0 | `unsupported_source` | Valid reader without a locator for this surface. No search, `match_count: null`. |
| 1 | `access_failed`, `missing_log`, `search_incomplete` | A file or directory could not be read or enumeration failed. |
| 2 | `invalid_arguments`, `invalid_source`, `unsafe_path` | Check the arguments, declared reader and authorization boundary. |
| 2 | `missing_manifest`, `invalid_manifest`, `insufficient_evidence`, `identity_conflict`, `mixed_session_ids`, `invalid_log` | The format or session evidence could not be established. Check the source manually. |
| 2 | `stale_selection`, `redaction` | Discard the handoff. Recheck the file and selected range before proceeding. |

Errors go to stderr without candidate names or private diagnostic text.
Only `--local` with a unique result adds `local.file`, `local.prefix_bytes`
and `local.binding`. Paths can contain native IDs. Keep the entire result
private. Pipe it to `art --json ingest inspect <adapter> --located-stdin`
with independently supplied `--harness`, `--sessions-root`, `--source-anchor`
and the appropriate range. This mode conflicts with `--file`.

Inspect repeats the search from the supplied root. It never opens a path
from stdin. It compares the root, surface, format, native ID, path, file
identity and SHA-256 binding of the complete prefix, then parses the checked
bytes. A new duplicate, replacement, truncation or rewrite of the prefix
invalidates the result. The same object can grow or finish a partial record
where the reader supports it. Retry if a concurrent write interrupts a
scan. Keep active logs open for further writes by omitting `--finalize`.

ART opens components relative to directory handles and rejects traversal,
symbolic links, Windows reparse points and non-regular inputs. On Unix
systems with search-only directory handles, ancestors of the authorized
root need search permission only. The root and directories enumerated
under it must be readable and searchable. Supply a local filesystem.
UNC and remote drives are excluded on Windows and common
network filesystems are rejected on Linux. A mounted filesystem's backing
store cannot always be identified. A query provides evidence at read time,
without locking writers or attesting to the file's earlier history.
There is no index, persistent receipt, implicit import or upload.

#### Explicit imports

Each import command reads the file of one source into `--run <RUN_ID>` or the
active Run of the worktree. The page of the source states what the command
reads, what its bounds select and what preview and import report.

- `art ingest codex --file <PATH> [--run <RUN_ID>] [--execution-id <ID>] [--producer-id <ID>] [--counter-start <STR>] [--source-anchor <ID>] [--from-ordinal <N>] [--to-ordinal <M>] [--finalize] [--year-month <YYYY-MM>]` reads the logs of [Codex CLI](sources/codex_cli_jsonl.md) and of [Codex Desktop](sources/codex_desktop_jsonl.md).
- `art ingest claude-code --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--source-anchor <ID>] [--since-ms <MS>] [--until-ms <MS>] [--finalize] [--year-month <YYYY-MM>]` reads a [Claude Code session transcript](sources/claude_code_transcript.md).
  - Preview and import report `pending_requests`, `pending_tools` and `pending_tail_only`, which is `true` when everything pending belongs to one request that no other request of the file follows, such as the request that runs the import in its own session.
  - An import writes a [coverage proof](sources/claude_code_transcript.md#coverage-proof) for each session of the file beside its records, counted in `events_written`; the same import of content it already proved writes none. The preview writes nothing and counts no proof in `events`.
  - An import into a Run that has not ended (`claude-code` and `claude-code-otel`) records what it left pending, keyed by reader, file and range, in the Git directory of the worktree that ran it (`<git-dir>/art/pending/<RUN_ID>.json`), replacing the earlier record of the same file and range. Both steps run while the import holds the Run's write lock. Before the import commits, it reads the file again: when the content is still what it read, the record of its selection is marked unconfirmed under a new generation, together with the SHA-256 of that content; a mark that cannot be written stops the import before it commits. After the commit, the counts are stored for that generation only and the record confirmed; a failure there prints a warning and leaves the record unconfirmed, which `art run end` refuses as evidence. Reading the file at another content marks the records of its other ranges stale until each is imported again. When the file changed after the import read it, the import still writes its records, marks every record of the file read at a content other than the current one stale, records its own selection as stale when it has no record yet, and prints a notice. An earlier read thus never replaces later evidence, and its selection is never left out of the check: `art run end` refuses the end until the selection is imported again. The record also keeps the import's producer and `--source-anchor`, so that `art run finalize` writes the same records, and the length of the content read, so that `art run defer` can check that the file still begins with it. It holds the local path of the file, is never published, and is removed when the Run ends or `art run clear-ended` clears its pointer; `art run defer` moves it into the deferred record. An import into an ended Run records nothing. Outside a Git working tree nothing is recorded.
- `art ingest claude-code-otel --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--source-anchor <SESSION_ID>] [--since-ms <MS>] [--until-ms <MS>] [--finalize] [--year-month <YYYY-MM>]` reads the [OTel logs of Claude Code](sources/claude_code_otlp.md).
- `art ingest antigravity --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--source-anchor <ID>] [--from-step <N>] [--to-step <M>] [--since-ms <MS>] [--until-ms <MS>] [--finalize] [--year-month <YYYY-MM>]` reads an [Antigravity transcript](sources/antigravity_transcript.md).
- `art ingest mcode --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--source-anchor <ID>] [--since-ms <MS>] [--until-ms <MS>] [--finalize] [--year-month <YYYY-MM>]` reads a [MiniMax Code session log](sources/minimax_code_session_jsonl.md).
- `art ingest zcode --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--source-anchor <ID>] [--since-ms <MS>] [--until-ms <MS>] [--finalize] [--year-month <YYYY-MM>]` reads the usage tables of a [ZCode session store](sources/zcode_session_store.md); `--source-anchor` names the session and is required.
- `art ingest opencode --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--source-anchor <ID>] [--from-seq <N>] [--to-seq <M>] [--finalize] [--year-month <YYYY-MM>]` reads the sessions, messages and parts of an [OpenCode session store](sources/opencode_session_store.md); `--source-anchor` names the session and is required.
- `art ingest inspect <codex|claude-code|claude-code-otel|antigravity|mcode|zcode|opencode> --file <PATH>` checks parsed events for redaction violations without appending them. Use the same range and finalization options for preview and import.

Both Codex commands identify the `source`. A nonempty unrecognized or mixed
log fails validation with exit code 2. A recognized log with no completed
events can succeed. The CLI format rejects the range options and uses
`--execution-id` and `--counter-start`.

`--since-ms` and `--until-ms` are inclusive time bounds in milliseconds that
select whole units, as [Range import](sources/ranges.md) states: a request
for the transcript, the OTel logs and MiniMax Code, a turn for ZCode, and a
request group by `PLANNER_RESPONSE.created_at_ms` for Antigravity, which
also takes the step bounds `--from-step` and `--to-step`. The transcript and
the OTel logs reject `--since-ms` after `--until-ms` (`inverted_range`). Codex Desktop takes
inclusive ordinal bounds and rejects the others, and step bounds are
rejected by every command but Antigravity. See
[Desktop import and replay](sources/codex_desktop_jsonl.md) for the range,
baseline and pending-tool rules of Codex Desktop.

Every import:

- `--producer-id` defaults to a fresh opaque `prod_<26-char-ulid>` per `(run_id, adapter, canonical_source_file)`, persisted locally in `producers.json` alongside `config.json` (never written to the public data repo). The producer ID is provenance only: it never enters an event identity or counter stream, and a replay under another producer is a duplicate.
- `--source-anchor` names the upstream conversation, thread or session when the log does not. Event identity derives from that anchor (published only as a digest) or from native event IDs, so importing a copy from another path or machine is idempotent. An anchor that contradicts the log fails validation.
- Writes are **idempotent and conflict-checked by `ingest_event_id`** at the JSONL layer: events already present in `<run_id>.jsonl` with identical content are skipped (`events_skipped_duplicate`), while a same-key collision with different content fails closed with exit code `2` without mutating disk. A replay compares upstream facts only: the producer is ignored, and a record without an anchor matches the same record with one.
- Each record belongs to one Run in the whole data repo, and so does each upstream message of a per-request delta. A record or message already present in another Run, in any business repo, fails with `record_owned_by_other_run`. A Run has one file: a write that would create a Run file while a file of the same Run exists in another business repo or month fails with `run_recorded_elsewhere`, so check `--repo` and `--year-month` with an explicit `--run`. Library writers follow the same checks.
- All writes hold the data-repo ingest lock `<data-repo>/.art/ingest.lock`, an operating-system file lock that a crashed process releases automatically. A second import waits up to 30 seconds and then fails. Claims of other Runs are checked against the rebuildable local catalog `.art/catalog.sqlite`, which reparses only Run files that changed; a write fails when part of the data repository cannot be read. A Run started by the CLI keeps its locks until the active Run pointer is published or the new file is withdrawn. The `.art/` directory ignores itself and is never published.
- A Run file with events of an earlier `schema_version` fails with `unsupported_schema_version` before any write and in `sync rebuild`. Convert v2 records as [architecture section 6.7](architecture.md#67-schema-version-and-existing-data) describes; collect a v1 Run again from its private log.
- Adapter input problems (missing or contradicting anchors, a missing `--execution-id`, unparsable records) exit `2` with `kind = validation`; unreadable files exit `1` with `kind = runtime`.

#### Preview identity and selection

```sh
art --json ingest inspect mcode --file "$log" --since-ms "$start" --until-ms "$end"
```

Read only a file and session you are authorized to inspect. Registry and
capability queries read no logs. Preview needs neither ART configuration
nor a Run. It may read records outside the selection to resolve context.
Omit `--finalize` for an active log.

The preview reports what the same import would offer for writing, before
duplicate and ownership checks. It opens no Run and changes no stored
event. It cannot prove ownership or coverage or decide which model a
commit should declare. After checking the selection and the active Run,
use the same file, source options and bounds for an authorized import.

- `identity.source` identifies the detected format. An empty Codex file can
  leave it unknown. `registry_version` identifies the bundled registry.
- `identity.observed_models` groups requests by the spelling observed in
  the log. [Report rules](architecture.md#34-model-ids-modelrs) resolve
  `canonical_id`. For example, `MiniMax-M4` and `minimax/MiniMax-M4` stay in
  separate rows with the same registered ID. Here `registered` describes
  the resolved ID. Check a declaration with `registry check`.
- Unknown or ambiguous names can contain arbitrary private text. They
  share a row with both IDs null and `registered: false`. The original log
  and import keep their spelling. Only registry-backed spellings without
  surrounding whitespace or control characters can be displayed.
  Missing names and the `unknown` sentinel count toward
  `identity.unattributed_requests`. Add this number to the rows' `requests`
  to recover the top-level request count. Tools, pending requests and
  Desktop usage summaries contribute nothing to that count.
- `identity.harness_version` is an observed three-part numeric engine
  version. When null, `version_reason` is `missing` (no evidence),
  `conflict` (different versions), `invalid` (unsafe or unsupported text)
  or `redaction` (a public-event check failed). A redaction failure also
  withholds every model and counts all requests as unattributed. Existing
  source checks still reject logs that require a missing or unsupported
  engine. Session-level evidence may be available even for an empty range.
- `range.requested` holds only supplied bounds. `unit` names the source's
  selection unit. Bounds are inclusive where supported. The corresponding
  `first_*` and `last_*` fields are the minimum and maximum observed
  positions, null when empty. Time fields use Unix milliseconds, with
  `missing_times` counting units that have no usable timestamp.

| Source | Actual bounds in `range` | Version evidence |
|---|---|---|
| Codex CLI | Whole execution, null unit and inclusivity | None |
| Codex Desktop | `first_ordinal`, `last_ordinal` of selected complete log records | Session metadata `payload.cli_version` |
| Claude Code transcript | `first_request_at_ms`, `last_request_at_ms` from the attempt or earliest message record, and from `sent` for compactions | `version` on the selected requests' records |
| Claude Code OTLP | Request bounds from `api_request` event timestamps | Selected events' `app.version` |
| MiniMax Code | Request bounds from `message.timestamp` | None |
| Antigravity | `first_step`, `last_step` and request bounds from published planner responses | None |
| ZCode | `first_turn_at_ms`, `last_turn_at_ms` from published units | `session.version` |
| OpenCode | `first_seq`, `last_seq` of published assistant messages | `session_v2.version` |

#### Copilot sources

Copilot has two readers. The OTel reader is the only one that writes
accounting facts; the journal reader reconciles an existing OTel primary.

- `art ingest copilot-otel --file <otel.jsonl> --run <RUN> [--session <ID>]`
  imports one complete source session. It requires an explicit `--run`, claims
  one root `invoke_agent` unit per trace, and writes the session's primary
  registration, its requests and its tools atomically. `--session` selects one
  `gen_ai.conversation.id` from a file that holds several sessions, which the
  App's append-only OTel file does; without it a multi-session file is
  rejected. `art ingest inspect copilot-otel` previews the same file and writes
  nothing, but it takes no `--session`: its statistics describe the whole
  shared file, not the preview of the session a later `--session` import would
  account. Select the session at import time, and treat an unscoped preview of
  a multi-session App file as a whole-file observation only.
- `art ingest copilot-session --file <events.jsonl> --run <RUN>` reconciles a
  persisted journal against an existing OTel primary. It writes zero events
  and rejects a journal call the primary cannot account for.
- `art copilot watch --file <otel.jsonl> --run <RUN> [--once] [--hook]` follows
  a growing OTel file. It never infers ownership from the active Run: the
  target Run is explicit. `--hook` reads the event JSON from stdin, accepts
  `sessionId` and Claude Code's `session_id`, verifies it against the file's
  source session, and runs one collection; a mismatch or a file with no chat
  span yet is refused. The cursor stops at the earliest pending span, so an
  invocation whose root span has not been exported yet is not skipped.
- `art copilot install-hooks --otel-file <path> --run <RUN>` writes the hook
  configuration that triggers one collection at `sessionEnd`.

The watcher keeps private state only: the session anchor, the source file, the
unit-to-Run binding, the source cursor, the last imported native IDs and the
runtime generation. Deleting that state never changes a committed statistic,
because the public facts and claims are the authority.

### Synchronization (`art sync`)

- `art sync pr --pr <N> --pr-range <A..B> --main-range <C..D> [--git-repo <PATH>] [--task <TASK_ID>] [--rework-rounds <N>] [--first-review-passed <BOOL>]`
  - Writes `original_oid -> main_oid` mappings to `data/v1/repos/<repo>/prs/<thousand-bucket>/pr-<N>.json`. Check `resolved` against `total_commits` even on success.
  - A pair whose `git patch-id --stable` differs at the same position is verified by replay: `git merge-tree --write-tree --merge-base=<original_oid^> <main_oid^> <original_oid>` must produce the tree of the landed commit. This recovers a commit whose hunk the new base already contained. A replay that yields a different tree or conflicts fails closed with `replay_tree_mismatch` or `replay_conflict`. Replay needs Git 2.40; without it ART falls back to the patch-id judgment, writes `replay unavailable: <reason>` into `unresolved_reason` and never resolves such a pair silently. `<reason>` is a stable classification with the exit code where it matters, for example `git merge-tree failed with exit code 128`; Git's raw error text, which may name local absolute paths, goes to stderr only and never into a record. A replay that fails at runtime also counts in `unavailable`; `supported` separates a missing capability from a runtime failure, and text output says which one happened. `--json` adds `replay` with `supported`, `attempted`, `matched` and `unavailable`.
  - Sync uses local Git history. Supply `--rework-rounds` for the verified number of review rounds that led to revisions. Use `0` for confirmed zero rounds. Set `--first-review-passed true` or `false` from the first independent review. Each omitted value is written as `null`. Repeating the command replaces the PR record, so supply all known values again.
  - Resync requires a readable, writable regular file. ART parses the existing record, checks that its repository and PR number match the destination, and rechecks the original bytes before replacing it. Resolve any identity conflict or unreadable record before retrying. The same rules for historical repository spelling apply as for reports.
  - Unix replacements preserve the owner, group and read, write and execute permissions. On Linux, ART also restores and verifies the POSIX access ACL before writing content. If the initial lookup reports no ACL (`ENODATA`) or no support for it (`EOPNOTSUPP`), ART still verifies ownership and permissions. All other ACL errors stop the replacement.
  - Validation and index rebuild check the repository key, record directory, thousand-bucket and filename against the recorded PR identity. They also recognize PRs misplaced under `tasks/`. A conflict reports the actual and expected paths and stops the PR import.
  - In schema v1, `review_rework_rounds` is a required key with a `null` or unsigned 32-bit integer value. Earlier builds, including the `v0.2.1` release, defaulted to `0`. Reports count stored zeros as zero rounds. Only review history can distinguish an old default from a confirmed zero. Update readers and validators that require an integer before sharing records with `null`.
- `art sync task --issue <N> --task <TASK_ID> [--status closed] [--note <TEXT>]`
  - Records closure metadata for non-PR tasks (e.g., research/review issues) into `data/v1/repos/<repo>/tasks/<thousand-bucket>/task-<N>.json`.
  - `sync pr --task` and `sync task --task` check the work item as in [Work items](#work-items) before writing.
- `art sync rebuild [--db <PATH>]`
  - Deletes and idempotently rebuilds the local SQLite derived cache from JSONL/JSON source files.

### Publication (`art publish`)

- `art publish (--task <TASK_ID> | --run <RUN_ID>) --via <pr|push> [--auto-merge [--merge-method <merge|rebase|squash>]] [--remote <NAME>] [--base-branch <BRANCH>] [--dry-run]`
  - Publishes the records of one unit to the remote of the data repository ([architecture section 7](architecture.md#7-publication-publishrs)). `--task` selects every Run file of the dataset that links the work item, Runs that link other work items too included, with the PR and task records of the work item; `--run` selects one Run file. A selected Run that has not ended (`run_not_ended`) or links no work item (`run_without_work_item`) is refused, as is a unit that selects nothing.
  - The remote is `origin` and the baseline its default branch unless `--remote` and `--base-branch` name others. The baseline branch is fetched first and, through a pull request, the branch of the unit as well; only then are the files read. The files that differ from the baseline are copied into a temporary worktree of the baseline commit and staged; the working tree, index and branch of the data repository do not change. A Run file must extend the records the baseline holds (`run_record_rewritten`). In the temporary worktree, `art validate` and the check of `--base` run on exactly what will be committed, and any violation stops the publication with exit code `2` before anything is pushed.
  - A section or PR number range that links to an archive is published at the path Git tracks, inside the archive. The baseline must hold the same link, so that its data root reaches each file where the local layout does (`layout_differs`); a link that leads out of the temporary worktree is refused.
  - A file equal to the baseline, line ends aside, is `unchanged` and not published again; when every file is, the command reports that there is nothing to publish and exits `0`. Other files are `added`, `appended` (a Run file) or `updated` (a PR or task record that `sync` rewrote).
  - The commit message and the title of a pull request are `data(<dataset>): record <work item or Run ID>`, with the published files in the body. `--via push` pushes the commit to the baseline branch; a remote that moved since the fetch rejects it, and the command can run again.
  - `--via pr` uses the branch of the unit, `art/<dataset>/task-<number>` or `art/<dataset>/<run_id>`. Everything that branch changed since it left the baseline must survive the publication: each of its Run files must be extended by the file published now, and any other file must already be in the baseline. A branch with records that the data repository lacks, pushed from another clone, stops the publication with exit code `2` (`unit_branch_ahead`); bring those records into the data repository first. The branch is reused without a push only when it already holds exactly what this publication would commit: every selected file as read now, and every other file it changed as the baseline holds it. Otherwise the commit is made again on the baseline, for example when a shared Run reached the baseline through another work item with more records than the branch holds. The new commit replaces the branch only while the branch is still at the head fetched before the files were read, so a publication that lands in between makes this push fail instead of being replaced by older files; publishing again then reads the newer files. The open pull request of the branch is reused, or one is opened with `gh`.
  - `--auto-merge` (with `--via pr` only) turns on auto-merge for the pull request while its head is still the commit of this publication (`gh pr merge --auto --match-head-commit`). The check applies when auto-merge is turned on. Once on, auto-merge stays on for later pushes of anyone with write access, so a later publication of the unit merges as well once its checks pass. Without `--auto-merge`, the auto-merge of a reused pull request stays as it is; turn it off with `gh pr merge --disable-auto` before publishing records that need a look first. A data repository with a merge queue needs no `--merge-method`; without one, give it, or the pull request stays open without auto-merge and the command fails with exit code `1`. Whether and when the pull request merges is for the rules of the data repository.
  - `git` and `gh` use the login the user already has; ART reads no token. `--via pr` needs `gh` installed and logged in to the host of the remote, which is checked before anything is pushed, and supports GitHub remotes only. Every `gh` call names that host, so `GH_HOST` cannot send it to another one. Publishing from a fork is not supported: without push access to the data repository, the push fails and records are submitted from a fork by hand.
  - `--dry-run` lists the files and how each differs from the baseline, without fetching, creating a worktree or branch, or pushing. It compares with the local remote-tracking branch and reports in `base_current` whether that is still what the remote names. It does not compare with the branch of the unit.
  - `--json` reports `dataset`, `task` or `run`, `via`, `dry_run`, `remote`, `base_branch`, `base` (the baseline commit), `files` (each with `path` relative to the data root, `git_path` as Git tracks it, `kind` of `run`, `pr` or `task`, and `status`), `published` (whether a commit was pushed), `branch`, `commit` (the commit pushed, or the head of the branch that already held the files) and `pull_request`. The pull request has `number`, `url`, `created` (`true` when this publication opened it, `false` when it reused one, `null` when it was found open after a failed attempt to open it), and `auto_merge` and `in_merge_queue` as the forge reports them afterwards. It adds `art_pin` when this build does not match the [pinned release](#pinned-release) at `base`, which is checked before anything is pushed.
  - An error after the push still exits `1`, and with `--json` its object on stderr also holds the fields above as far as they are known: `published`, `branch`, `commit` and `pull_request`. `pull_request_unknown: true` means that a lookup or an attempt to open the pull request failed without an answer, so whether the branch has an open pull request is not known. Publishing again is safe in every case: it pushes nothing when the branch already holds the files, and reuses an open pull request.

### Reporting & Diagnostics (`art report`)

Run a report without format flags for Pretty. It groups rows into
sections, shows status symbols and separates thousands. An explicit
`--pretty` gives the same output. Pipes and `NO_COLOR` disable ANSI
colors while keeping the layout. The CLI never switches formats based
on the terminal width, destination or caller.

For an agent reading a summary, append `--compact`. Each row has a
fixed label, a `|` separator and named fields. Both views select the
same examples in the same order. Only Pretty can use color.

Check the destination and [cache path](../skills/agent-run-tracker/references/reconciliation.md)
first. Pass any verified `--db <PATH>` to every query. Choose one form.

```sh
art --repo "$repo" --data-repo "$data" report task "$task"
art --repo "$repo" --data-repo "$data" report summary
art --repo "$repo" --data-repo "$data" report doctor
art --repo "$repo" --data-repo "$data" report task "$task" --compact
```

For the full work item, all warnings or an exact aggregate, request JSON
on the first query. For one Run, see [Run details](#run-details-within-a-work-item).
Insert `--json` immediately after
`art`, removing `--compact` or `--pretty` if present. The three flags
are mutually exclusive (exit 2). Check the [exit code](#5-exit-code-contract) before
parsing stdout. Rerunning a report reads the data again.

```sh
art --json --repo "$repo" --data-repo "$data" report task "$task"
art --json --repo "$repo" --data-repo "$data" report summary
art --json --repo "$repo" --data-repo "$data" report doctor
```

For a smaller full report, add `--minify` to the JSON query. These two
placements are equivalent. Run just one.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report task "$task"
art --json --repo "$repo" --data-repo "$data" report task "$task" --minify
```

`--json` alone keeps the original indentation. On `report task`,
`report runs`, `report links`, `report breakdown`, `report compare`, `report summary` and `report doctor`, `--json --minify`
emits the same complete JSON object on one line with a final newline. All rows, field
order, numbers, nulls and whitespace inside strings are preserved.
Using `--minify` without `--json`, with either text flag, or outside `report`
fails validation (exit 2). Errors go to stderr and leave stdout empty.

For Task, Summary and Doctor, both text views show counts before selecting
examples. A shown fraction
counts displayed items over all items in that collection. Follow the
details hint for the complete JSON. Model distributions show the top
three entries by count, with ties broken by name. Unregistered models
are listed separately, up to two. An empty selection does not establish
that the data root is correct. Compare validation and Run counts against
expectations even on exit 0.

- **Task** shows up to three Runs, prioritizing failures, cancellations,
  aborts and incomplete evidence. Distinct, rare problems get preference
  over repeated examples. Each row keeps its full ID, role, status,
  effective coverage and gap. Each displayed Run with a gap counts toward
  the warnings shown. If a gap reason appears only on omitted Runs, a
  separate warning gives one representative Run ID and the number of
  Runs with that reason. It counts as one displayed warning. Other
  coverage warnings are grouped independently.
  Check `uncertain_coverage` and `coverage_warnings` independently.
  The fraction `complete_runs / total_runs` measures Run coverage only.
  Under each work item a shared Run counts whole. In JSON `shared_runs`
  counts these Runs and `runs` includes `task_ids` and `shared`.
  Unknown token totals are `null` in JSON and `unknown` in text.
  Separate request records, cumulative snapshots and Run summaries.
  Check `request_count_known` and `request_latency_known` before using
  counts or latencies. Run API time is an aggregate in ms. Tool attempts,
  logical calls, cumulative time and active union time have distinct fields.
- **Summary** counts each Run once. `complete_runs` counts Runs of complete
  coverage and `lower_bound_runs` those that miss nothing but lower bounds
  (Doctor below); neither counts in the other. `total_tasks` counts distinct nonempty
  work items across Run links and synced PRs. `total_requests` sums the
  records in `model_effort_requests`. These can include snapshots, so the
  displayed model record count alone cannot establish actual request count.
- **Doctor** counts items, which can overlap on one Run. It shows up to two
  examples per category. Check all four arrays even on success
  (`completeness_gaps`, `unresolved_commits`, `missing_rework_rounds`,
  `unregistered_models`). A Run that is not complete goes to
  `lower_bound_runs` instead of `completeness_gaps` when it misses nothing
  but lower bounds: it was ended as `complete`, or as `partial` with a gap
  reason, and every reason of its effective coverage is
  `transcript_unrecorded_calls`, `otel_delivery_unconfirmed` or
  `uncollected_tail`, with the `missing_response_records` that
  `uncollected_tail` qualifies. Reasons are read as recorded (`art run
  restore` above). Its totals are lower bounds as for any partial Run,
  but it needs no action, so it counts as no item; the text views show
  its count beside the coverage gaps, and `--compact` as `lower_bound`. A
  Run ended as `unknown`, or as `partial` without a reason, stays among the
  gaps. A Run of either array whose Claude Code transcript requests keep
  `transcript_unrecorded_calls` lists in `coverage_checks` the checks its
  [coverage proofs](sources/claude_code_transcript.md#report-rule) miss,
  in order, omitted when empty; the text views show up to two examples
  under `Transcript checks`, grouped by the checks they miss, which count
  as no item. `open_runs` lists the Runs that started more than a day before the
  report and have no end, with their `started_at_ms`, such as a deferred
  Run nobody closed (`art run finalize`); each counts as an item, and
  `--compact` shows their count as `open`. An unresolved commit with no recorded reason
  has an unknown cause. A link recorded with an abbreviated OID, as
  `run link-commit` wrote one before it expanded `--oid`, is resolved only
  to the one commit of all PR records that starts with it, and only when
  that commit's `Agent-Run:` trailer names the link's Run or the link names
  its PR (see
  [architecture section 5](architecture.md#5-deterministic-rebase-sha-backfill-git_syncrs));
  otherwise its reason is `abbreviated_oid: no single PR commit attributed
  to this Run or to the linked PR starts with it`. Use JSON for full
  original OIDs. `art_pin`
  compares this build with the [pinned release](#pinned-release), and
  counts as an item unless it is `matched` or `absent`.

A partial request or logical tool call makes the Run's effective coverage
partial in all reports and `run list`, even after `run end` declares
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
| `observed_rounds` | Sum of known counts, or `null` (`n/a` in Compact, `unknown` in Pretty) if none are known. With no synced PRs the text shows just that fact. |

For a rework rate over known outcomes, the denominator is
`zero_round_prs + reworked_prs`. The rate is undefined if this is zero.

#### Work item breakdown

For one distribution or an interval comparison use `report breakdown` when
listed by `art report --help`. Check the destination and cache first. Select
one query. Keep the same verified `--db` option when applicable.

```sh
art --repo "$repo" --data-repo "$data" report breakdown "$task"
art --repo "$repo" --data-repo "$data" report breakdown "$task" --by status --compact
art --json --minify --repo "$repo" --data-repo "$data" report breakdown "$task" --by model
```

The default is Pretty by role. `--by` takes one of `role`, `harness`,
`model`, `status` or `all`. Append `--same-clock` only after verifying that
the Run timestamps are comparable. It is a one-query assertion. It cannot
resolve missing intervals or inconsistent measurements. Both text formats
show every selected group and all distinct warning codes. Both JSON formats
return the same object. There is no per-Run list or raw transcript here.

- `runs` counts the work item's unique Runs. `shared_runs` count in full here
  and in each linked work item. Deduplicate by Run ID before combining work
  items. `no_commit_runs` and `failed_or_cancelled_runs` can overlap. The
  latter includes aborts. A review without a commit still contributes.
- `tokens` is exact input plus output under Task coverage. Cache and reasoning
  are already included. If exact consumption is unknown, `observed_tokens`
  can give a proven lower bound, including when just one side is known.
  Pretty marks a bound with ≥ and Compact uses `observed_`. Null denotes
  unknown. Zero is a measured value.
- Each key under `by` is an independent distribution. Never add dimensions.
  When exact, `attributed_tokens + unattributed_tokens = tokens`. Otherwise
  the exact split is null. Optional `observed_attributed_tokens` and
  `observed_unattributed_tokens` come from disjoint evidence. A difference
  of lower bounds cannot establish a remainder. `reason` explains limits.
  Optional `attributed_cost` and `unattributed_cost` apply the same rule to
  USD evidence: exact subtraction runs only when both Task total and assigned
  sum share one non-mixed exact `cost_basis` with no tree overlap or missing
  usage; otherwise lower bounds and `mixed` splits come directly from disjoint
  evidence without subtracting lower bounds.
  Pretty divides an exact group amount by the positive exact Task total,
  including any unattributed share. Other shares display a dash.
- `groups` are sorted by key. Run groups count Runs and show the sum and
  count of reported wall times. A missing outcome retains a null key and
  leaves its tokens unattributed. Model groups count direct records by
  canonical model, effective effort and kind. Only requests naming a model
  support assignment. Snapshot and summary labels carry no token claim.
  Two snapshots of 9,000 and 1,000 can give an exact 90%/10% role split
  while leaving all 10,000 unattributed by model. There is no allocation of
  Run wall time to models. Independent subagent request deltas count toward
  the work item and can prove `observed_unattributed_tokens` (`tree_scope`).
  A tree summary that may cover a child still requires an overlap check.
- `pr_rework` keeps the PR counts and observed rounds defined above, even
  with no Runs. Check the provenance of historical zero counts before
  interpreting them. Without explicit evidence, `rework_retry_evidence`
  is `no_links_in_run_details`. When present, [linked subtotals](#repair-and-retry-evidence)
  cover the named scopes. Complete attribution remains unproven, so
  `pr_rework.rework_tokens`, `pr_rework.rework_wall_ms`, `retry_tokens`
  and `retry_wall_ms` stay null.

| Field under `timing` | Meaning in milliseconds unless noted |
| --- | --- |
| `reported_wall_ms`, `wall_records` | Sum of reported wall times and number of reports. Null sum if none or overflow. A partial sum covers only those reports. |
| `clock` | `single_run`, `caller_confirmed`, `unverified` or `not_applicable`. |
| `union_ms`, `span_ms` | Duration covered by at least one Run, and latest end minus earliest start. |
| `parallel_ms`, `overlap_extra_ms` | Duration with at least two Runs active, and sum of interval lengths minus union. Three simultaneous Runs for 10 ms contribute 10 and 20 respectively. |
| `gap_ms` | Span minus union. No inference about who was waiting. |
| `unavailable_reason`, optional `conflicts` | An invalid timeline leaves all five interval metrics null. Each wall conflict identifies the Run, the reported value and the duration from timestamps. |

Reasons include `no_runs`, `missing_interval`, `invalid_interval`,
`wall_mismatch`, `overflow` and `clock_unverified`. Half-open intervals can
touch and zero-length intervals are valid. Overlap does not measure time
saved. These intervals include waits and may overlap tool, request, CI and
human activity. They cannot establish delivery time or acceptance.

A valid empty selection succeeds with empty groups and unknown amounts.
Specify each option once. Invalid arguments exit 2 before loading data.
Configuration, cache and query failures exit 1. Diagnostics use redacted
stderr and leave stdout empty. For full warnings use `report task --json`
with the task ID. For the underlying direct and tree evidence see
[Run details](#run-details-within-a-work-item). A new invocation can see
later evidence.

#### Repair and retry evidence

Ordinary Runs need no extra step. A verified review, a retry and an
acceptance decision are separate claims. Keep them only with permission.
Do not infer them from a role, a failed Run, commit mappings, a merge,
nearby timestamps or a shared task ID. ART verifies local identities,
scope and consistency offline. The person or agent supplying a source ID
must independently verify what that source says.

```sh
art --repo "$repo" --data-repo "$data" report links "$task"
art --repo "$repo" --data-repo "$data" --json --minify report links "$task" --run "$run"
art --repo "$repo" --data-repo "$data" --json sync links --file batch.json --dry-run
art --repo "$repo" --data-repo "$data" sync links --file batch.json --expect "$preview"
art --repo "$repo" --data-repo "$data" report breakdown "$task" --compact
```

Use the exact `preview` value from the dry run. A direct write without
`--expect` is also supported. A preview writes no data or cache. A changed
result fails confirmation with `preview_changed`. Keep the batch outside
the data tree. Use a regular local JSON file up to 8 MiB.

This synthetic batch links an entire repair Run to the first verified
revision round on PR 7. Replace the identities with locally verified ones.
The data repository must already declare the dataset, contain the ended
Run with this work item, and have a PR record linking it to the same task.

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

- Link and evidence IDs are positive decimal strings of at most 19
  digits without leading zeros. Assign a stable link ID within the task.
  Source IDs refer to independently checkable records within their source
  and project. No URLs, free text, paths, raw messages or authored usage.
- A `github_review` requires a positive PR number and a verified positive
  round. Across all work items in the dataset, active links with the same
  review ID must name the same PR and round (`review_conflict`). Revoke
  an incorrect binding before or alongside its correction. If a Git merge
  brings conflicting claims together, revocation-only batches can retire
  them one task at a time. Validation and rebuild fail until all conflicts
  have been cleared. Unknown PR
  totals remain unknown, even with one verified link. Known totals must
  cover the round. Fix historical default zeros from evidence first.
  For an independent review without a PR, use
  `{"kind":"independent_review","run":"<review-run>","id":"7002"}`.
  This needs a different ended review Run on the task and adds no PR round.
- A `retry` requires `previous_run` on the same work item and a source
  `{"kind":"local_record","id":"1002"}`. The named predecessor may be
  one of several attempts. Self references and cycles across batches fail.
  No PR is required. The old attempt retains its own status and cost.
- `decisions` can be supplied later. Each binds one link to a `check_run`
  or `local_record` and an `accepted` or `rejected` result. Conflicting
  outcomes for the same source and link fail. Different sources can
  disagree, reported as `conflict`. No decision means `unknown`. A decision
  changes neither measured effort nor the work item's acceptance status.

**Scope.** Use `{"kind":"run"}` only when the whole Run belongs to the
claim. For a mixed Run, query `report links` with its full `--run` ID.
Only that view returns the candidate records and expands selected
references. The task-wide subtotal still covers the entire work item.
Select only independently verified requests by copying complete
`reference` values into `{"kind":"requests","refs":["q_…"]}`.
A null reference and a reason identify an ineligible record. ART requires
an individually named direct delta request with an exact token total.
Cumulative snapshots, summaries and tree records cannot be split, even
when an adjacent difference is known. When intent is known but the
boundary is not, use `{"kind":"unmeasured"}`. Leave the link out entirely
when intent is uncertain.

**Reading the result.** `linked` is omitted from breakdowns without a
record. Otherwise read `repair`, `retry`, `both` (intersection) and `union`
(deduplicated). One request can answer both questions. A proven empty
intersection has zero tokens. An absent category has unknown tokens.
`tokens` or `wall_ms` is exact for the named scope only. Its
`observed_tokens` or `observed_wall_ms` holds a proven lower bound when
available instead. Missing evidence stays null. Check `reasons`,
`unmeasured_links` and `stale`. Shared Runs and tree summaries cannot be
charged as exclusive direct work. A complete selection of known requests
does not establish that a transcript is exhaustive. For example, selecting
200 + 150 tokens as repair and 150 + 250 as retry proves 600 unique tokens.
If the transcript can omit calls, selecting that whole Run proves only
a floor of 600.

Count cumulative time once per distinct whole Run with consistent times.
Request latency, token proportions and gaps never allocate Run duration.
`union_ms` is the time covered by trusted intervals. For multiple Runs
both reports need `--same-clock` to establish comparability. Two nested
Runs lasting 80 and 60 seconds can accumulate 140 seconds while covering
80. None of these subtotals increases the task total. `report compare`
does not sum the linked amounts across tasks. Its
`task_links_not_aggregated` includes revoked history. Use `report links`
to check which links remain active.

**Correction and sharing.** A batch appends normalized claims to
`tasks/<thousand-bucket>/links-<number>.json`. Repeating identical facts
is a no-op. Mismatched IDs, source conflicts or missing references reject
the whole batch. No silent replacement or automatic publication occurs.
ART binds the selected evidence at write time. Unrelated requests do not
change a partial binding. A missing or changed selected record makes a
claim stale. Reports withhold its amount. Validation, explicit cache
rebuild and publication reject unresolved stale evidence. To retire a
claim, submit `revocations` with a `link_id` and its exact `binding` from
`report links` JSON, using the same dataset and task headers. Supply a
new ID for the correction. The old record and decisions stay auditable.
Do not include ART-generated bindings in new links.

Upgrade readers, validators and publishers before sharing the first file.
Older versions can reject or skip it. No backfill is required. Review
`publish --task … --dry-run` for the `links` file and every affected Run.
`publish --run` selects no task links. Authorization to save locally does
not grant permission to publish. For reproducible synthetic cases run
`cargo test --test cli_workflow reports::links` and
`cargo test --test publish task_links` from the source checkout.

#### Comparing work items

Use `compare` when the project has a frozen cohort and independent acceptance
evidence. Check `art report --help` first. The [example manifest](../examples/cohort.json)
pairs with the public sample. Its single synthetic item illustrates an
accepted delivery with incomplete token coverage. Run these commands from the repository root.

```sh
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json --compact
art --json --minify --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
```

The query takes one local UTF-8 JSON file (up to 8 MiB). It reads the same
sources and refreshes the same disposable cache as Task. Review the cache
destination first, including any configured default. The query never writes
to the data repository, imports the manifest, resolves its references or
contacts GitHub. No acceptance system integration is required. Freeze all
source files, including PR records and counter context, at the declared
cutoff. ART checks available timestamps and relies on the caller for the
snapshot identity, undated facts, completeness and independence of the review.
A label cannot prove that a changing checkout matches a historical snapshot.

**Manifest v1**

Use the example as a template. Start with the complete planned intake,
including tasks that have no Run, no commit, no PR, or no successful attempt.
Choose a single task family and difficulty stratum before inspecting results.
The project supplies the labels and evidence from an external evaluation.
Use opaque identifiers (1–96 ASCII letters, digits, dots, underscores or
hyphens, without `..`). Harness and model IDs can have slash-separated
components, up to 160 bytes in total. Keep private review text and personal
data out of both the file and identifiers.

| Field | Meaning |
| --- | --- |
| `schema_version` | Integer 1. Unknown or duplicate fields are errors. |
| `scope` | Dataset key matching the selected repo, study ID, snapshot ID, task family, difficulty and an optional common delivery clock ID. All times are nonnegative Unix milliseconds. The intake window is `[start_ms, end_exclusive_ms)`. The observation period ends just before `cutoff_ms`, at or after the intake window's end. |
| `groups[]` | Unique plan ID (reserve `all`), acceptance rule and token basis IDs, and a nonempty `strategy` of role assignments. A strategy can combine multiple agents. Each assignment names a role, with optional Harness, model and effort. Keep tokenizer, caching and counting conventions fixed within one token basis. |
| `members[]` | Unique canonical work item ID in the dataset's declared GitHub repository, group ID, entry time inside the intake window and optional verified work start. The start must fall between entry and the first known decision. |
| `outcome` | `accepted` or `abandoned` requires `decision_ref` and `outcome_ms`. Use `open` with a reference confirming work still in progress at cutoff, without a terminal time. Otherwise use `unknown` with neither. |
| `first` | The first independent decision under this group's rule. `pass` and `changes` need `first_ref` and `first_at_ms`. A verified `not_submitted` requires just a reference. Use `unknown` without either field for missing evidence. |

Use null or omit missing optional fields. Decision times must lie between
entry (inclusive) and cutoff (exclusive), in chronological order. An
accepted member cannot have skipped submission. An open or abandoned member
cannot have a passing first decision under this contract. A Run status,
merge, task closure, or PR round count alone supplies no independent verdict.

**Reading the comparison**

- Each row describes the preassigned plan. In JSON, `observed` pairs Run
  roles and Harnesses with direct model, effort and measurement evidence.
  A Run with only tree records retains its role and Harness with null
  measurement fields. When present, `tree_observed` lists the models,
  efforts and kinds recorded within a tree. Even an individual tree request
  leaves the executing role and Harness unknown. Only conflicts in
  `observed` trigger `plan_deviation`. Missing metadata cannot confirm
  compliance. A model named on a cumulative reading cannot claim all the work.
- `included` counts the union of Runs and applies the same counter
  projection and tree coverage as Task. Include failures, cancellations,
  retries, work on abandoned items, work after acceptance before cutoff,
  unfinished work and uncommitted reviews. A Run shared inside a group
  counts once. A Run with tree records and its descendants stay together
  for group assignment, even when their request deltas add. A Run or tree
  spanning groups enters `cross_group` and the whole cohort once. It
  contributes to no exact group total. A component touching another queue
  or predating entry appears only as `outside` exposure. ART never prorates
  a Run.
  An empty child under a subtree summary does not by itself weaken that
  reading. Explicit usage gaps, overlapping descendant measurements and
  Runs without any covering evidence can still prevent an exact total.
- `per_accepted` preserves numerator and denominator. Divide the whole
  included token amount by the number of confirmed acceptances. With zero
  acceptances or unknown outcomes the result is null. An incomplete
  numerator can prove a lower bound for a known positive denominator.
  `observed_tokens`, `lower_bound` and ≥ indicate bounds. No evidence
  gives null. `per_accepted_cost` reports accepted-normalized USD when the
  included slice has a single `cost_basis`; mixed bases (`cost_basis = "mixed"`)
  isolate per-basis totals under `cost_by_basis` (keeping top-level
  `estimated_cost_usd` and `observed_estimated_cost_usd` explicitly `null`) and
  emit `cost_basis_mismatch`, `pricelist_version_mismatch` (when pricelist
  versions differ), and `pricelist_entry_mismatch` plus `pricelist_mismatches`
  (when the same canonical model hits different `(effective_date, tier)` entries).
  Cost comparisons are decoupled from `token_basis_mismatch` (`mixed` token
  schemas still aggregate `all.included`, `per_accepted_cost`, `cross_group`,
  and `outside` USD evidence), and Compact output renders explicit
  `total_usd=<...> observed_usd=<...>`. `unavailable` lists
  `["repair_time", "retry_time", "human_intervention"]` (`price_comparison`
  is supported via read-only pricelist recomputation and native cost evidence).
  An open cohort describes progress at cutoff. Avoid comparing final efficiency
  while outcomes can still change.
- The independent first-pass fraction uses `first_passed / first_known`.
  A failed first decision followed by abandonment stays in the denominator.
  Check `not_submitted` and `first_unknown` separately. PR rounds count
  each repo and PR number once. Unknown rounds, zero rounds and no PRs
  have distinct counts. The failed/cancelled, abandoned-only and no-commit
  review slices use direct records on included Runs. They may overlap.
  Abandoned-only requires every linked item to be abandoned. A slice with
  no Runs has no measured amount. Without explicit links, even Run details
  cannot establish retry or repair costs.
- Delivery measures accepted work from verified start to acceptance.
  `delivery_ms` holds the measured subset in ascending order. P50 and P90
  use the observation at one-based rank `ceil(n × p)` and require all
  accepted items to be timed and every outcome known. Run wall time and
  work-item span measure different intervals. Report throughput, fees
  and human intervention separately when external evidence supports them.
- Compare only like populations. Different token bases suppress combined
  token amounts. Different acceptance rules suppress combined rates and
  delivery distributions. Counts remain descriptive. Check warnings,
  observation length, coverage and sample size before drawing conclusions.
  `different_follow_up` flags unequal empirical distributions of time from
  entry to cutoff. The report assigns no score or causal effect.

A valid empty or incomplete cohort exits 0. Invalid arguments
(`invalid_arguments`), missing dataset declarations (`undeclared_dataset`)
and invalid manifest content (`invalid_cohort`) exit 2 before opening the
cache. Read, source snapshot, projection and cache failures exit 1.
Errors use redacted stderr. JSON and minified JSON
contain the same full result. The text formats retain all plans and show
gaps. To inspect a link, use the original manifest and the work item's
`report breakdown` or `report runs` against the same frozen source.

**Offline check**

Run `cargo test --test cli_workflow reports::compare` from the source tree.
The three-plan fixture has 12 items, 9 accepted, 22 distinct Runs and
54,900 tokens, including 18,300 on unsuccessful attempts. B takes 240
median minutes and 7,200 tokens per acceptance against A's 360 and 6,000.
C uses 5,100 with two observed rework rounds against A's one. Adding
3,600 cancelled tokens raises A to 7,200. A separate shared 900-token review
raises the overall numerator once and leaves A and B with lower bounds.
These synthetic differences illustrate tradeoffs without estimating the
performance of any actual model.

#### Run details within a work item

For one known Run, use its full ID. For a focused investigation, select the
same failure group as the Task report or the same coverage gaps as Doctor.
Check the destination and disposable cache as above. Run one query and keep
any verified `--db "$cache"` argument.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report runs "$task" --run "$run"
art --repo "$repo" --data-repo "$data" report runs "$task" --failed-or-cancelled
art --repo "$repo" --data-repo "$data" report runs "$task" --incomplete --compact
```

Supply at least one selector. Specify each option at most once, even across
subcommand boundaries. Multiple selectors mean
intersection. `--run` matches a complete canonical Run ID within the named
work item. `--failed-or-cancelled` includes failed, cancelled and aborted
Runs. `--incomplete` selects effective coverage other than complete, including
unknown coverage and gaps without a reason. For a single exact status the
existing `run list --task "$task" --status failed` is still available.

Pretty (default), `--compact`, `--json` and `--json --minify` return every
match in Run ID order. JSON has four top-level fields. `task_id` identifies
the work item, `total_runs` counts its Runs before filtering, `matched_runs`
is the length of `runs`. A valid but absent ID and an ID outside this work item
give the same empty result (exit 0). Neither triggers a broader query. An
invalid selector or format fails with exit 2. Configuration, cache and load
errors exit 1. Errors leave stdout empty and use redacted stderr.

Each row keeps the nine fields of the Task's `runs[]` plus Harness, start
and end times and [per-Run evidence](architecture.md#run-detail-queries).
Shared Runs count whole with their original task links. Within `direct`
and optional `tree_records`, `tokens.exact` and `tokens.observed` distinguish
proven values from lower bounds. The latter is absent if identical. Pretty
marks a lower bound with `≥` and Compact uses an `observed_` prefix. Missing
values stay unknown. Model groups distinguish requests from snapshots and
summaries. A model name on a snapshot alone cannot establish the model's
token use. `tree_records` includes individual subagent requests as well as
summaries that may overlap descendants. For work item totals, all warnings
or a single complete snapshot use `report task` JSON from the start. Each
new invocation reads the current files again.

### Work items

A work item is a GitHub issue, or a pull request without one, named
`gh:<owner>/<repo>#<number>`: an owner and repository name as GitHub
spells them and a positive number without leading zeros, for example
`gh:illusion-tech/laneflow#1742`. A Run links each of its work items once,
with `run start --task`, `run link-task` or `run restore --task`, and an
ended Run links at least one. One Run may link several work items worked
on together; `report task` then counts it whole under each of them.

A dataset, the repository key under `data/v1/repos`, records the work
items of one repository, which the data repository declares in
`data/v1/datasets.json`:

```json
{
  "schema_version": 1,
  "datasets": {
    "laneflow": { "work_items": "gh:illusion-tech/laneflow" }
  }
}
```

A key is the dataset's directory name as written, and other fields are
refused. Only a declared dataset takes records: every write needs the
declaration, with or without a work item, so a data repository holds it
before the first Run starts. Every writer and `art validate` apply the
same checks:

| Code | Meaning |
| --- | --- |
| `invalid_work_item` | The work item is not `gh:<owner>/<repo>#<number>` |
| `work_item_elsewhere` | The work item belongs to another repository than the one declared for the dataset |
| `dataset_undeclared` | The dataset holds records, or a write targets it, but the declaration names no repository for it; validation reports it once per dataset |
| `invalid_datasets` | The declaration cannot be read as above |
| `run_without_work_item` | An ended Run links no work item |
| `work_item_after_end` | A work item is linked after the end of the Run |

The declaration belongs to the maintainers of the data repository: ART
writes records, never the declaration, and `validate --base` treats a
change to it as no appended data.

## 5. Exit Code Contract

| Exit Code | Meaning | Typical Causes |
| --- | --- | --- |
| `0` | Command completed | Check coverage, mapping and validation counts separately. A root without `data/v1` can pass with zero files. |
| `1` | Runtime error | Missing data root or active run, unreadable input, Git or SQLite error, a `validate --base` revision that names no commit, a rejected push or a `gh` failure in `publish` |
| `2` | Validation failure or argument parsing error | Invalid ID, conflicting events, redaction violation, a published record rewritten or removed against `validate --base` or `publish`, a Run not ready to publish, or invalid option value |

With `--json`, application errors have a `kind` of `runtime` or `validation`
on stderr. Invalid arguments also produce a validation diagnostic. Check the diagnostic
locally and stop publication on any error.

## 6. Not built

- `art wrap -- <CMD>...`: Automatic subprocess wrapper that starts/ends a run and ingests child harness output on exit.
- `art listen-otel`: Local OTLP/HTTP collector endpoint for real-time streaming from OTel-capable harnesses.
