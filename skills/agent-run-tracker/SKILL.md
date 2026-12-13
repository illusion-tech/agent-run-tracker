---
name: agent-run-tracker
description: Use the art CLI to set up, record, inspect or reconcile a coding agent run in a Git worktree, or to diagnose an art report. Record only when the user or an authorized repository policy requests tracking.
---

# Agent Run Tracker

These steps use `art 0.5.2`. For a status check, use `art --json run status`.
For a report, [check the destination and cache](references/reconciliation.md)
without starting a run. Installing this Skill grants no permission to record or
publish. Leave consent, commit conventions and external issue creation to the
project. If tracking is declined, skip it. If authorization or destination is
unclear, pause tracking and continue the underlying task.

## Check or install the CLI

Check `art --version` and the relevant subcommand's `--help`. If the CLI is
missing and installation is authorized, install the approved release from
crates.io, or build an approved commit.

```sh
cargo install agent-run-tracker --version 0.5.2 --locked
art --version
```

A crates.io package records no source commit, because Cargo cannot read
this repository's SHA-256 history. If the project requires a reviewed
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
registered ID of the actual harness and entry point: `art run start` refuses
any other value and names candidates only, which you verify before choosing
one. For Claude Code, `--harness-version` is the engine
version: the `version` of the latest record in this session's transcript
that names one, read before `art run start`. It is not the Desktop app
version, and `claude --version` reports the installed CLI, which may differ
from the engine of a Desktop session. For ZCode it is the core version that
wrote the session, such as `0.18.4`: the `version` of the session's row in
the session store, and not the Desktop app version. For OpenCode it is the
version that wrote the session, such as `2.4.6`: the `version` of the
session's row in the session store, and not the installed CLI version. An
import never fills it in from the store. Omit `--harness-version` if
unknown. Choose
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
art --repo "$repo" --data-repo "$data" --json run start --task "$task" --role "$role" --harness "$harness" --harness-version "$version"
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
  verified original OID with `art --json run link-commit --oid "$oid"`.
  Add `--role contributing` for a supporting run. Use the returned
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
