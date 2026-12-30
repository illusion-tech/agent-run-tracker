# Setup, validation and versions

[Command reference](../cli-design.md)

Declare a dataset, validate a candidate against its baseline and verify the installed build.

[Top-level setup & validation](#top-level-setup--validation) ·
[Validation](#validation) ·
[Build origin](#build-origin) ·
[Pinned release](#pinned-release)

## Top-level setup & validation

- `art init --data-repo <PATH> [--repo <NAME>] [--db <PATH>]` replaces the
  selected [user configuration](configuration.md#user-configuration). `--repo` defaults to
  `laneflow`. With explicit flags, the other commands work without `init`.
- `art new-id` generates a Run ID: `run_` followed by 26 lowercase Crockford
  Base32 digits. The ULID encodes a 48-bit UTC millisecond timestamp and 80
  cryptographically random bits. A first digit above `7` would exceed 128 bits
  and is rejected.
- `art validate [DATA_REPO] [--base <REV>]` checks the records of a data
  repository. See [Validation](#validation).
- `art version` reports the version, commit and source of this build. See
  [Build origin](#build-origin).

### Validation

`art validate` checks every JSONL and JSON record of the data repository for:

- the event schema and the syntax of Run IDs;
- the redaction rules;
- an `ingest_event_id` that is unique in the whole data repository;
- a registered harness in the `run_started` of each Run
  (`unregistered_harness`, see [registry](../registry.md));
- the work items of each dataset (see [Work items](details.md#work-items)).

`--json` reports `files_checked`, `events_checked`, `errors` and `notices`. A
notice, such as the records of a retired source, is no error.
[Scope of validation](configuration.md#scope-of-validation) states which files are read and
when validation stops.

`--base <REV>` then compares the data repository with the Git commit that
`<REV>` names. This is where a data repository that receives commits enforces
the append-only rule of
[Run files](../architecture/execution.md#61-principles). Violations are listed with the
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

### Build origin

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

### Pinned release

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
