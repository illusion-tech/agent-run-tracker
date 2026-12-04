---
name: agent-run-tracker
description: Use the art CLI to set up, record, inspect or reconcile a coding agent run in a Git worktree, or to diagnose an art report. Record only when the user or an authorized repository policy requests tracking.
---

# Agent Run Tracker

These steps use `art 0.2.1`. For a status check, use `art --json run status`.
For a report, [check the destination and cache](references/reconciliation.md)
without starting a run. Installing this Skill grants no permission to record or
publish. Leave consent, commit conventions and external issue creation to the
project. If tracking is declined, skip it. If authorization or destination is
unclear, pause tracking and continue the underlying task.

## Bind the worktree and destination

1. Check `art --version` and the relevant subcommand's `--help`. If missing
   and installation is authorized, install from an approved commit with
   `cargo install --locked --git https://github.com/illusion-tech/agent-run-tracker --rev "$rev"`
   and recheck. Do not replace an existing executable without permission.
2. In the business worktree, check `git rev-parse --show-toplevel` and
   `git rev-parse --git-dir`. Inspect `ART_REPO`, `ART_DATA_REPO` and the
   defaults in `ART_CONFIG` or `~/.config/art/config.json` locally.
3. Set `$repo` to the approved single directory name for this project.
   Reject empty names, path separators, `.` and `..`. Set `$data` to the
   resolved local data root outside the business tree. Once the destination
   and visibility are approved, create a missing directory or clone the
   designated data repository. The task ID does not select the destination.
   Pass both flags at start, sync and report even when user defaults exist.
4. Explicit flags work without initialization. Only to save new, authorized
   defaults, run `art init --data-repo "$data" --repo "$repo"`. This replaces
   the selected config. Preserve existing defaults when switching projects.
   Keep the config and its sibling `producers.json` private and outside both
   repositories.

## Start or resume

Set the quoted variables in each command to verified values. Use the actual
harness and entry point. Omit `--harness-version` if unknown and `--task` if
unassigned. Choose `implementation`, `review`, `research`, `verification` or
`triage` for `$role`.

1. Run `art --json run status`. Only start if the command succeeds and
   `active` is `null`. Resume an existing run only when its ID, task, harness,
   role, repository and data root match the intended work. On conflict, stop.
   Never end someone else's run or edit `<git-dir>/art/active-run.json`.
2. Use one writer per worktree. In 0.2.1 a second start replaces the pointer.
   Status checks cannot prevent races. Use separate worktrees for concurrent runs.
3. For a new run, note the source session and starting log boundary locally.
   Start once and verify the returned ID and destination against the active run.

```sh
art --repo "$repo" --data-repo "$data" --json run start --task "$task" --role "$role" --harness "$harness" --harness-version "$version"
art --json run status
```

Keep the verified `run_id` and `year_month` for recovery. IDs are `run_` plus
26 lowercase Crockford Base32 digits, with the first in `0`–`7` and no
`i`, `l`, `o` or `u`. If the pointer is missing or differs after start,
stop and reconcile the returned record before retrying.

## Record and verify

- Recheck the active run before writing. For each real commit, link its
  verified original OID with `art --json run link-commit --oid "$oid"`.
  Add `--role contributing` for a supporting run. Use the returned
  `Agent-Run:` trailer only where project policy permits it.
- [Inspect, import and end the run](references/ingestion.md), including
  failed or cancelled attempts. Keep unknown metrics `null`. A successful
  task can have partial telemetry.
- [Validate, sync and report](references/reconciliation.md) for PRs,
  tasks without PRs, cache rebuilds, errors and recovery.

Keep raw logs, prompts, messages, tool output, command arguments, absolute
paths, accounts, secrets and actual bills out of shared records. Use short,
non-sensitive gap codes. Never copy raw CLI diagnostics or local state into
issues or commits. Stop on redaction failure. Publish only reviewed, validated
records with separate authorization.
