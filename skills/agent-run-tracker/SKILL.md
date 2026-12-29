---
name: agent-run-tracker
description: Use art to look up and check harness and model IDs offline, discover supported sources, inspect an approved log, track a coding agent run or diagnose a report. Record only when the user or an authorized repository policy requests tracking.
---

# Agent Run Tracker

Installing this Skill grants no permission to record or publish. Consent,
commit conventions and the creation of external issues stay with the project.
If tracking is declined, skip it. If the authorization or the destination is
unclear, pause tracking and continue the underlying task.

| Task | Where to go |
| --- | --- |
| Install this Skill | [Install the Agent Skill](references/installation.md) |
| Look up or check a harness or model ID | [Check identity offline](#check-identity-offline), then stop |
| See the active Run | `art --json run status` |
| Read a report | [Read a report](#read-a-report); no Run is needed |
| Track a Run | [Discover a source](#discover-a-source-before-recording), then the sections after it |
| Publish records | [Publish authorized records](references/reconciliation.md#publish-authorized-records) |

For a person who asks for a language, add `--lang zh-CN` or `--lang en`.
`--lang auto` ignores `ART_LANG` and follows the system for one invocation. In
automation, rely on option names, diagnostic codes and JSON fields: the
display language changes neither Compact nor JSON output, including strings
such as `preview`, `guidance`, `refine` and error messages.

## Read a report

First [check the destination and the cache path](references/reconciliation.md#check-the-data-and-reports).
Choose the narrowest query that answers the question:

| Question | Command |
| --- | --- |
| Totals or a complete snapshot of a work item | `report task "$task"` |
| One Run of a work item | `report runs "$task" --run "$run"`; stop if no row matches |
| Distribution by `role`, `harness`, `model`, `status`, `runtime` or `agent` | `report breakdown "$task" --by role` |
| Recorded repair and retry evidence | `report links "$task"` |
| Comparison of similar work items | `report compare --cohort "$file"` |

Choose the format by reader: no format flag for a person, `--compact` for a
quick summary, and `--json --minify` to load a whole report into context on
one line.

- Add `--same-clock` to a breakdown only when the clocks are verified to be
  comparable.
- Unknown values stay unknown, retry and repair costs included. Do not query
  more Runs to infer missing repair or retry links, and keep linked subtotals
  apart from the cost of the whole task. To record new evidence with
  authorization, follow [Record a verified link](references/reconciliation.md#record-a-verified-link).
- A comparison needs an approved local manifest and its frozen dataset. Verify
  intake, acceptance rules, token bases and observation windows. Keep
  unsuccessful attempts in the numerator, read whole-cohort results instead
  of adding task rows, and report lower bounds, unknown outcomes and
  unallocated shared work. A merged PR alone does not confirm independent
  acceptance.

## Check or install the CLI

The released `art 0.11.0` lacks T3 Code Desktop. The T3 procedures here
require a reviewed build with the advertised capabilities. Check its
revision even if it still reports 0.11.0. Use the CLI and Skill from
the same release or revision. With another version, check that `--help` of a command
lists an option before you use it. Never start a Run to test an ID.

`art --version` appends where the build comes from: the commit and its UTC
date, with `-dirty` for changed inputs, or `crates.io`, `registry`, `package`
or `source unknown`. `art --json version` returns the fields used below.

A build matches the release that a project pins when `version` equals the
pinned version and one of these holds:

- `source` is `git`, `commit` equals the pinned full commit ID and `dirty` is
  false;
- `source` is `crates_io`: Cargo built it from the package it downloaded from
  crates.io, as `cargo install` does.

A `registry` build does not match: another registry, such as a mirror, may
serve other files under the same version. Neither does a `package` build, such
as one from a local `cargo package`.

`art --json report doctor` applies these rules to the data repository's
`art-version.json` and reports the result as `art_pin`. `art run start` and
`art publish` report a mismatch.

These values are self-reported. They expose a mistaken local build, not a
deliberately modified one. `art 0.8.0` prints only its version, which a
development build can share. For it, only `cargo install --list` naming
`agent-run-tracker v0.8.0:` without a local path shows a crates.io install.

### Install a prebuilt binary

Download or install only with authorization, and do not replace an existing
executable without permission. Each GitHub Release attaches binaries that the
release workflow built from the release commit. GitHub attests each archive
and the executable in it, which proves where a binary came from.

```sh
cargo binstall --strategies crate-meta-data agent-run-tracker@0.11.0
```

This installs only the attached executable. Releases attach one for Linux
(`x86_64` and `aarch64`, glibc 2.35 or later) and Windows (`x86_64`). Where
there is none, such as on macOS or before the release is public, the command
fails. Without `--strategies`, it may build from source instead. It checks no
attestation, so verify the installed file against the pinned commit `$commit`:

```sh
gh attestation verify "$(command -v art)" --repo illusion-tech/agent-run-tracker \
  --signer-workflow illusion-tech/agent-run-tracker/.github/workflows/release.yml \
  --source-digest "$commit"
```

In PowerShell, pass `(Get-Command art).Source` as the file. The command reads
the attestation from GitHub, so `gh` must be installed and logged in. If it
cannot run, the match is not confirmed. A verified executable reports `source`
`git` and that commit, so it also matches by the rules above.

### Install from source

From crates.io:

```sh
cargo install agent-run-tracker --version 0.11.0 --locked
art --version
```

A crates.io package records no source commit because of
[Cargo's SHA-256 Git limitation](https://github.com/rust-lang/cargo/issues/14942).
If the project requires a reviewed commit, build that commit with Cargo and a
Git that supports SHA-256. Set `$rev` to the approved full commit ID and
`$src` to a new absolute checkout path outside the business and data
repositories. Stop on any error.

```sh
git clone --no-checkout https://github.com/illusion-tech/agent-run-tracker.git "$src"
git -C "$src" switch --detach "$rev"
git -C "$src" rev-parse HEAD
```

Build only if the printed ID equals `$rev`:

```sh
cargo install --locked --path "$src"
art --version
```

Check that the installed binary is on `PATH` and reports the expected version.

## Check identity offline

These commands need only the installed CLI: no tracking, Git worktree, data
repository, session file or network. Use either option alone or both. Replace
the MiniMax values with evidence from the actual session.

```sh
art --json registry lookup --harness "MiniMax Code" --model MiniMax-M4
art --json registry check --harness minimax/minimax-code/desktop --model minimax/MiniMax-M4
```

1. Read `match` and `candidates` for each input. Narrow the query if `refine`
   is present. Verify the main session's entry point and the model actually
   used for the work, even for a single suggestion. Never infer a specific
   model from a family name or a harness. Leave an ambiguous declaration
   unresolved.
2. Check only verified spellings. Require exit `0` and `valid: true` for each
   ID. Exit `2` gives validation details on stderr, exit `1` a runtime
   failure. This checks registration only. Compare `registry_version` with the
   registry that the consuming project pins, and follow its commit checks.
   Check again at commit time if the session changed models.
3. For identity-only work, stop here.

## Discover a source before recording

```sh
art --json ingest capabilities --harness minimax/minimax-code/desktop
```

This query reads no logs. It lists the formats and flags that this build
supports for a verified harness ID. An empty list or `supported: false` means
that it has no matching reader. A listed reader does not show that a log
exists on this machine.

For a hosted engine, first check whether the installed release offers
`registry check --runtime`. On builds that support it, verify the engine
independently of the entry surface and model. For T3 Code Desktop check
`--harness t3tools/t3code/desktop` and the actual runtime, then query the
same combination with `ingest capabilities`. A release that lacks the
surface cannot record that Run. Never substitute a direct entry point.

For a direct Codex CLI Run, use [verified process metering](references/sources/codex_cli_jsonl.md#verified-process-metering)
only if `process_meter` is advertised, the pin supports the facts and
independent launch evidence is available. Keep one primary source per
thread. A turn count cannot stand in for a request count.

Respect `inspect_only`. For T3, preview an authorized explicit native
file and range with the same host and engine. When the source advertises
`guarded_import`, follow the [hosted procedure](references/ingestion.md#hosted-t3-requests).
When the task switches engines or uses Claude Code, check for
`timeline.schema_version = 5` and [collect the T3 task across engines](references/ingestion.md#collect-a-t3-task-across-engines).
Use a fresh ART Run on the same work item for each confirmed change of engine,
provider instance or native session. For a released worktree or an earlier
missed segment, follow [handoff and backfill](references/ingestion.md#transfer-control-or-register-missed-work). For long threads, [collect in
overlapping intervals](references/ingestion.md#long-t3-threads) before
earlier launch metadata leaves the recent window. Keep unmeasured
launches visible in the selected interval.
If `guarded_import.turn_evidence` is available, [collect the selected
Codex turn](references/ingestion.md#collect-a-t3-codex-turn) using one
T3 item and the original file. A running prefix can be extended after
the turn completes. Keep the runtime version separate from the host
version. Omit unknown
declarations. Report observed requests separately and leave the total unknown when
`request_coverage.exact_request_count` is null. Check the data repository
pin before using any new event kind.

If `ingest evidence --help` is available, [check independent evidence](references/ingestion.md#independent-evidence)
for an authorized T3 Run. Where supported, outcome evidence can also
refer to a verified direct Codex process. Keep pending, unknown and
conflicting results separate. Never manufacture an inventory from the
selected file. Keep the configured, requested and provider-reported
models separate. Report a missing provider model as unknown.
On builds supporting guarded corrections, check the [versioned import
rules](references/ingestion.md#hosted-t3-requests) for a Codex revert
or a revised planner measurement. A `nonterminal_poll` is a resolved
wait that observed a running cell. If a tool attempt remains pending,
unknown or disputed, obtain its result or declare the
[tool gap](references/ingestion.md#finish-once).

On releases with `report task --members`, [inspect assignments](references/ingestion.md#fixed-members)
before attributing work to an agent or item. Keep the storing Run intact.
For [work results](references/ingestion.md#work-results), check delivery,
adoption and independent review separately. When publishing corrections
or work results, review both ends and every affected file before
confirming the exact scope.

If the file is unknown, check `sources[].locate.supported` for the verified
surface and format. [Locate the session](references/locating.md) only with
independent evidence of the session and authorization to read the candidates in
the chosen directory. Otherwise use a verified `--file` or record the gap.

Read a private log only with permission and a verified session. Follow the
[import guide](references/ingestion.md) to save the native starting position
and preview the intended range, which works before a Run exists. Starting,
importing and publishing each need their own authorization.

## Bind the worktree and destination

1. In the business worktree, check `git rev-parse --show-toplevel` and
   `git rev-parse --git-dir`. Read `ART_REPO`, `ART_DATA_REPO` and the defaults
   in `ART_CONFIG` or `~/.config/art/config.json` locally.
2. Set `$repo` to the approved repository key, such as `demo` or `org/demo`.
   Use `/` between names and the spelling of the existing directory. Reject
   empty components, `.`, `..`, backslashes and drive prefixes.
3. Set `$data` to the resolved local data root, outside the business tree. Once
   the destination and its visibility are approved, create a missing directory
   or clone the designated data repository. The task ID does not select the
   destination.
4. Pass `--repo` and `--data-repo` at start, sync and report, even when user
   defaults exist. They work without initialization. Run
   `art init --data-repo "$data" --repo "$repo"` only to save new, authorized
   defaults. It replaces the selected config, so preserve existing defaults
   when you switch projects. Keep the config and its sibling `producers.json`
   private and outside both repositories.

## Start or resume

Set the quoted variables in each command to verified values.

| Variable | Value |
| --- | --- |
| `$harness` | The exact checked entry point. |
| `$version` | Add `--harness-version "$version"` only for a verified entry version. With T3, an observed `identity.runtime_version` belongs to the engine. Use it only with a verified `--runtime` and a release that accepts `--runtime-version`. Omit unknown versions. |
| `$role` | `implementation`, `review`, `research`, `verification` or `triage`. |
| `$task` | A work item: a GitHub issue, or a pull request without one, written `gh:<owner>/<repo>#<number>`. |

A work item must belong to the repository that the data repository declares for
`$repo` in `data/v1/datasets.json`. ART refuses any other and never edits the
declaration. Without a declaration, it writes nothing to `$repo`, not even a
Run started without a work item: ask the maintainers of the data repository to
add it. Pass `--task` once for each work item known at the start. Work items
done together in one Run, such as a batch of small issues, all link to that
Run.

1. Run `art --json run status`. Start only if the command succeeds and `active`
   is `null`. Resume an existing Run only when its ID, work items (`task_ids`),
   harness, role, repository and data root match the intended work. On a
   conflict, stop unless a confirmed release authorizes the explicit handoff
   procedure. Never end someone else's Run or edit
   `<git-dir>/art/active-run.json`. If your Run already ended,
   [check the remaining pointer](references/reconciliation.md#clear-a-pointer-after-end).
2. Use a separate worktree for each concurrent Run. ART refuses a second start
   in a worktree. On refusal, inspect status and ownership. Never bypass a lock,
   or start again while an activation or rollback is uncertain.
3. For a new Run, note the source session and its starting boundary locally:
   - **Claude Code transcript**: the start of the task's first request, which
     comes before `art run start`. Use the time of the prompt that began the
     task or, when one prompt serves several tasks, the verified start of the
     task's first request.
   - **Claude Code session events**: the `ended_at_ms` of the Run before this one
     in the same session, if there was one. `inspect --turns` finds the turns of
     a Run by it and by the start and the end of the Run. A turn belongs to the
     Run in which it began, so start a new Run in a new turn if you can.
   - **ZCode**: the start of the task's first turn, the time of the prompt that
     began it. A range selects whole turns.
   - **OpenCode**: the `seq` of the task's first message in the session store.
     A range selects whole messages by `seq`.
4. Start once, and verify the returned ID and destination against the active
   Run.

```sh
art --repo "$repo" --data-repo "$data" --json run start --task "$task" --role "$role" --harness "$harness"
art --json run status
```

Keep `run_id`, `year_month`, the work item IDs and `started_at_ms` locally for
[recovery](references/reconciliation.md#recover-a-saved-run). A Run ID is
`run_` plus 26 lowercase Crockford Base32 digits: the first is `0` to `7`, and
none is `i`, `l`, `o` or `u`. If the pointer is missing or differs after the
start, stop and reconcile the returned record before you retry.

## Record and verify

- **Work items.** Link each work item that joins later with
  `art --json run link-task --task "$task"` before the end. Links are only
  added, and repeating one changes nothing. `art run end` refuses a Run without
  a work item, and an ended Run takes no new one.
- **Commits.** Recheck the active Run, then link each real commit by its
  verified original OID with `art --json run link-commit --oid "$oid"`. Run it
  in the Run's worktree, or with `--run` in a linked worktree of the same
  repository while the Run is active. There an abbreviation is expanded, and
  the returned `original_oid` is the full OID recorded. Anywhere else, such as
  another clone, a fork or after the end, pass the full OID. Add
  `--role contributing` for a supporting Run. Use the returned `Agent-Run:`
  trailer only where project policy permits it.
- **Usage and end.** [Inspect, import and end the Run](references/ingestion.md),
  including failed or cancelled attempts. Never end a Run without its matching
  active pointer. Inspect [per-metric coverage](references/reconciliation.md#read-full-results)
  when available. Keep a measured zero distinct from a missing value.
  Declare pending tools separately from missing model responses.
- **Checks and publication.** [Validate, sync and report](references/reconciliation.md)
  for PRs, tasks without PRs, cache rebuilds, errors and recovery.
  [Publish authorized records](references/reconciliation.md#publish-authorized-records)
  with `art publish` in separate steps: preview, check where the push goes and
  which pull requests it would update, get exactly that scope approved, then
  publish. Stop if any of this cannot be established in full.

Keep raw logs, prompts, messages, tool output, command arguments, absolute
paths, accounts, secrets and actual bills out of shared records. Use short,
non-sensitive gap codes. Never copy raw CLI diagnostics or local state into
issues or commits. Stop on a redaction failure. Publish only reviewed and
validated records, with separate authorization.
