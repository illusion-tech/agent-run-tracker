---
name: agent-run-tracker
description: Use art to look up and check harness and model IDs offline, discover supported sources, inspect an approved log, track a coding agent run or diagnose a report. Record only when the user or an authorized repository policy requests tracking.
---

# Agent Run Tracker

For setup, see [Install the Agent Skill](references/installation.md).
For IDs alone, [check the registry](#check-identity-offline) and stop there.
For a Run status check, use `art --json run status`.
For a report, [check the destination and cache](references/reconciliation.md)
without starting a run. For a quick summary, append `--compact` if
`art report --help` lists it. Otherwise read the default text. Leave off
format flags for a person viewing the report. With a known work item and
Run ID, check `art report --help` for `runs` and use `report runs "$task"
--run "$run"` with JSON and the verified destination. Stop if no row
matches. For work item distributions check for `breakdown` and select
one dimension with `report breakdown "$task" --by role` or the appropriate
`harness`, `model` or `status` choice. Only add `--same-clock` for verified
comparable clocks. Keep unknown retry and repair costs unknown.
Use `report task` JSON directly for totals or a complete snapshot.
For comparisons check for `compare` and use `report compare --cohort "$file"`
with an approved local manifest and its frozen dataset. Verify intake,
acceptance rules, token bases and observation windows. Keep unsuccessful
attempts in the numerator. Read whole-cohort results directly instead of
adding task rows. Report lower bounds, unknown outcomes and unallocated
shared work. A merged PR alone cannot confirm independent acceptance.
Do not request more Run details to infer missing repair or retry links.
If `links` is available, read `report links "$task"` for explicit evidence.
For authorized capture follow [record a verified link](references/reconciliation.md#record-a-verified-link).
Keep linked subtotals separate from whole-task costs.
If `art report --help` lists `--minify`, prefer `--json --minify` when
reading a full report into context. The entire JSON object fits on one line.
Installing this Skill grants no permission to record or
publish. Leave consent, commit conventions and external issue creation to the
project. If tracking is declined, skip it. If authorization or destination is
unclear, pause tracking and continue the underlying task.

If `art --help` lists `--lang`, use `--lang zh-CN` or `--lang en` for a
person who requests that language. `--lang auto` bypasses `ART_LANG` for
one invocation. Keep using stable options, diagnostic codes and JSON fields
in automation. Display language does not change Compact or JSON, including
string values such as `preview`, `guidance`, `refine` and error messages.

## Check or install the CLI

This Skill targets `art 0.8.0`. Use the CLI and Skill from the same release
or reviewed revision. Check `art --version` and the relevant subcommand's
`--help`. Never start a Run to test an ID.

Releases after 0.8.0 report where a build comes from. `art --version`
appends the commit and its UTC date, `-dirty`, `crates.io`, `registry`,
`package` or `source unknown`, and `art --json version` returns the fields used below.

To match a release that a project pins, require `version` to equal the
pinned version and one of the following:

- `source` is `git`, `commit` equals the pinned full commit ID and `dirty`
  is false;
- `source` is `crates_io`: Cargo built it from the package it downloaded
  from crates.io, as `cargo install` does.

A `registry` build came from another registry, such as a mirror or an
alternate registry, which may serve other files under the same version. It
does not match, and neither does a `package` build, such as one from a
local `cargo package`.

Releases after 0.8.0 also compare themselves with the data repository's
`art-version.json`: `art --json report doctor` reports the result as
`art_pin`, and `art run start` and `art publish` report a mismatch by the
same rules.

These values are self-reported: they expose a mistaken local build, not a
deliberately modified one. `art 0.8.0` prints only its version, which a
development build can share, so for it only `cargo install --list` naming
`agent-run-tracker v0.8.0:` without a local path shows a crates.io
install.

Releases after 0.8.0 attach prebuilt binaries to their GitHub Release. The
release workflow builds them from the release commit, and GitHub attests
each archive and the executable in it, which proves where a binary came
from. To confirm that the executable on `PATH` is the pinned release, verify
it against the pinned commit `$commit`:

```sh
gh attestation verify "$(command -v art)" --repo illusion-tech/agent-run-tracker \
  --signer-workflow illusion-tech/agent-run-tracker/.github/workflows/release.yml \
  --source-digest "$commit"
```

In PowerShell, pass `(Get-Command art).Source` as the file. The command
reads the attestation from GitHub, so `gh` must be installed and logged in;
if it cannot run, the match is not confirmed. Such an executable reports
`source` `git` and that commit, so it also matches by the rules above.
Download or install one only with authorization.
`cargo binstall --strategies crate-meta-data agent-run-tracker@<VERSION>`
installs only the attached executable, and fails where there is none, such
as on another target or before the release is public. Without
`--strategies` it may build from source instead. It checks no attestation,
so verify the installed file afterwards.

For an authorized install of this release from crates.io, run

```sh
cargo install agent-run-tracker --version 0.8.0 --locked
art --version
```

A crates.io package records no source commit because of
[Cargo's SHA-256 Git limitation](https://github.com/rust-lang/cargo/issues/14942).
If the project requires a reviewed
commit, build it instead: use Git with SHA-256 support and Cargo. Set `$rev`
to the approved full commit ID and `$src` to a new absolute checkout path
outside the business and data repositories. Stop on any error.

```sh
git clone --no-checkout https://github.com/illusion-tech/agent-run-tracker.git "$src"
git -C "$src" switch --detach "$rev"
git -C "$src" rev-parse HEAD
```

Only build if the printed ID equals `$rev`. Git handles the SHA-256 checkout.
Cargo installs from that local directory.

```sh
cargo install --locked --path "$src"
art --version
```

Check that the installed binary is on PATH and reports the expected version.
Do not replace an existing executable without permission.

## Check identity offline

These commands need only the installed CLI. They work with tracking off,
outside Git, without a data repository, a session file or network access.
Use either option alone or both. Substitute evidence from the actual
session for the MiniMax example.

```sh
art --json registry lookup --harness "MiniMax Code" --model MiniMax-M4
art --json registry check --harness minimax/minimax-code/desktop --model minimax/MiniMax-M4
```

1. Read `match` and `candidates` for each input. Narrow the query if
   `refine` is present. Verify the main session's entry point and the
   model actually used for the work. A single suggestion still needs
   verification. Never infer a specific model from a family name or a
   harness. Keep ambiguous declarations unresolved.
2. Check only verified spellings. Require exit 0 and `valid: true` for
   each supplied ID. Exit 2 gives validation details on stderr. Exit 1
   signals a runtime failure. This checks registration only. Compare
   `registry_version` with the consumer's pinned registry and follow its
   commit checks. Recheck at commit time if the session changes models.
3. Stop here for identity-only work. No collection step is required.

## Discover a source before recording

```sh
art --json ingest capabilities --harness minimax/minimax-code/desktop
```

`harness.adapters` in lookup maps each candidate ID to adapter names.
Use the verified ID to query the formats and flags of this build. This
query reads no logs. An empty list or `supported: false` means this build
has no matching reader. A listed reader cannot establish local availability.

If the file is unknown, check `sources[].locate.supported` for the verified
surface and format. Follow [locating a desktop session](references/locating.md)
only with independent session evidence and authorization to read candidates
in the chosen directory. Otherwise use a verified `--file` or record the gap.

Read a private log only with permission and a verified session. Follow the
[source guide](references/ingestion.md) to save the native starting position
and preview the intended range. Preview works before a Run exists. Start,
import and publish only within the project's respective authorizations.

## Bind the worktree and destination

1. In the business worktree, check `git rev-parse --show-toplevel` and
   `git rev-parse --git-dir`. Inspect `ART_REPO`, `ART_DATA_REPO` and the
   defaults in `ART_CONFIG` or `~/.config/art/config.json` locally.
2. Set `$repo` to the approved repository key, such as `demo` or `org/demo`.
   Use `/` between names and the existing directory spelling. Reject empty
   components, `.`, `..`, backslashes and drive prefixes. Set `$data` to the
   resolved local data root outside the business tree. Once the destination
   and visibility are approved, create a missing directory or clone the
   designated data repository. The task ID does not select the destination.
   Pass both flags at start, sync and report even when user defaults exist.
3. Explicit flags work without initialization. Only to save new, authorized
   defaults, run `art init --data-repo "$data" --repo "$repo"`. This replaces
   the selected config. Preserve existing defaults when switching projects.
   Keep the config and its sibling `producers.json` private and outside both
   repositories.

## Start or resume

Set the quoted variables in each command to verified values. Use the
exact checked entry point for `$harness`. Only add `--harness-version "$version"`
when reliable session evidence identifies the engine, for example a
consistent `identity.harness_version` in the approved preview.
Omit the flag for a null or uncertain value. Installed CLI and Desktop
versions can differ from that engine. Import never fills it in. Choose
`implementation`, `review`, `research`, `verification` or `triage` for
`$role`.

A work item is a GitHub issue, or a pull request without one, written
`gh:<owner>/<repo>#<number>`. It must belong to the repository that the
data repository declares for `$repo` in `data/v1/datasets.json`; ART refuses
any other and never edits the declaration. Without that declaration, ART
writes nothing to `$repo`, even a Run started without a work item: ask the
maintainers of the data repository to add it. Pass `--task` once for each work
item known at the start. Work items done together in one Run, such as a
batch of small issues, all link to that Run.

1. Run `art --json run status`. Only start if the command succeeds and
   `active` is `null`. Resume an existing run only when its ID, work items
   (`task_ids`), harness,
   role, repository and data root match the intended work. On conflict, stop.
   Never end someone else's run or edit `<git-dir>/art/active-run.json`.
   If your run already ended, [check the remaining pointer](references/reconciliation.md#clear-a-pointer-after-end).
2. Use separate worktrees for concurrent runs. Releases before `v0.3.0` can
   replace a pointer on a second start. Builds with the worktree lock refuse
   conflicting starts. On refusal, inspect status and ownership. Never bypass
   a lock or start again while activation or rollback is uncertain.
3. For a new run, note the source session and starting log boundary locally.
   For a Claude Code transcript, the boundary is the start of the task's
   first request, which comes before `art run start`: the time of the prompt
   that began the task, or, when one prompt serves several tasks, the
   verified start of the task's first request.
   For ZCode, it is the start of the task's first turn, the time of the
   prompt that began it: a range selects whole turns.
   For OpenCode, it is the `seq` of the task's first message in the
   session store: a range selects whole messages by `seq`.
   Start once and verify the returned ID and destination against the active run.

```sh
art --repo "$repo" --data-repo "$data" --json run start --task "$task" --role "$role" --harness "$harness"
art --json run status
```

Keep `run_id`, `year_month`, the work item IDs and `started_at_ms` locally for
[recovery](references/reconciliation.md#recover-a-saved-run). IDs are `run_` plus
26 lowercase Crockford Base32 digits, with the first in `0`–`7` and no
`i`, `l`, `o` or `u`. If the pointer is missing or differs after start,
stop and reconcile the returned record before retrying.

## Record and verify

- Link each work item that joins the Run later with
  `art --json run link-task --task "$task"` before the end. Links are only
  added; a repeated link changes nothing. `art run end` refuses a Run
  without a work item, and an ended Run takes no new one.
- Recheck the active run before writing. For each real commit, link its
  verified original OID with `art --json run link-commit --oid "$oid"`
  from the Run's worktree, or with `--run` from a linked worktree of the
  same repository while the Run is active: there an abbreviation is
  expanded, and the returned `original_oid` is the full OID recorded.
  Anywhere else, such as another clone, a fork or after the end, pass the
  full OID. Add `--role contributing` for a supporting
  run. Use the returned
  `Agent-Run:` trailer only where project policy permits it.
- [Inspect, import and end the run](references/ingestion.md), including
  failed or cancelled attempts. Never end a run without its matching
  active pointer. Keep unknown metrics `null`. A successful task can have
  partial telemetry.
- [Validate, sync and report](references/reconciliation.md) for PRs,
  tasks without PRs, cache rebuilds, errors and recovery, and
  [publish authorized records](references/reconciliation.md#publish-authorized-records)
  with `art publish`.

Keep raw logs, prompts, messages, tool output, command arguments, absolute
paths, accounts, secrets and actual bills out of shared records. Use short,
non-sensitive gap codes. Never copy raw CLI diagnostics or local state into
issues or commits. Stop on redaction failure. Publish only reviewed, validated
records with separate authorization.
