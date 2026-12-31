# Global options and destinations

[Command reference](../cli-design.md)

Choose the language, data directory and dataset. Check which settings take precedence and which paths ART can open.

[2. Global options & configuration precedence](#2-global-options--configuration-precedence) ·
[Display language](#display-language) ·
[Adding a language](#adding-a-language) ·
[Destination and configuration](#destination-and-configuration) ·
[User configuration](#user-configuration) ·
[Repository keys](#repository-keys) ·
[Linked record directories](#linked-record-directories) ·
[Run months](#run-months) ·
[Scope of validation](#scope-of-validation) ·
[Paths that are not UTF-8](#paths-that-are-not-utf-8) ·
[Cache file](#cache-file) ·
[Registry discovery and checks](#registry-discovery-and-checks)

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

1. Copy the four files under [locales/en](../../locales/en) and translate whole
   messages. Keep the message IDs and the named values, and use a grammatical
   selector where the language needs one. ART formats counts as exact integers
   before it inserts them.
2. Register the catalog and its system tags in
   [src/i18n.rs](../../src/i18n.rs) and add the accepted CLI value.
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
| [`preflight`](preflight.md#workflow-preflight) | Both global flags are required. A conflicting worktree pointer stops the check. Neither the environment nor the config supplies a destination. |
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
[month migration steps](worktrees.md#migrate-an-older-run-month) before you move a file.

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
`default_db_path`. Without either:

- `report` and `run list` keep one cache per dataset in
  `<data-repo>/.art/projections/`, which Git ignores. If it cannot serve, they
  load the records in memory and give the same result. This happens when the
  directory is read-only, another command holds the cache for more than a
  second, the data cannot be compared or has just changed, or the cache is
  damaged. The directory has its own `.gitignore`. ART does not use it with
  other rules there, and leaves any file alone that it did not create.
- `report compare` uses memory.
- `sync rebuild` uses `<data-repo>/.cache/telemetry.db`.

Pass `--db :memory:` to use no cache file. You can delete
`.art/projections/` while no command uses it, to free its space, about 55 MB for
100,000 records, or if reports stay slow because the cache is damaged. Keep the rest of `.art/`, which holds draft receipts.

`report` and `run list` reuse the content of either cache when nothing it was
made from has changed, and give the same result as a new load. ART compares
the size, times and identity of every file and directory under `data/v1`, the
local draft receipts, the dataset key and the `art` program itself. After any
difference, or if a source cannot be compared, such as a symbolic link, the
command loads everything again. Data changed in the last two seconds is loaded
each time. `report compare` and `sync rebuild` always load.

For reuse, name the data repository by a path without symbolic links and keep
a cache file of your own out of its top directory. A subdirectory such as `.cache/` works.

A load replaces the whole content of the cache in one transaction, so a
failed load leaves the previous content. ART creates the file when it is
absent, empties a cache of another layout version and recreates a damaged
cache of its own at a path that you chose. It refuses any other file and leaves its bytes unchanged
([architecture section 6.8](../architecture/local-state.md#68-local-state-ingest-lock-and-catalog)).
Use `--db` only for a disposable cache.

<a id="registry"></a>
### Registry discovery and checks

`art registry lookup` and `art registry check` accept any combination of
`--harness <VALUE>`, `--runtime <VALUE>` and `--model <VALUE>` with at least
one input. They use the [bundled registries](../registry.md), read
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
