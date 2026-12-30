---
name: art-telemetry
description: Optional telemetry of agent-run-tracker development with art itself. Checks art.telemetry.enabled, requires the released art binary that the data repository pins, always selects --repo agent-run-tracker, records, publishes and syncs Runs, and tracks unsupported harnesses and unregistered models in Issues.
---

# ART Development Telemetry

We record our own development of `agent-run-tracker` with `art`. This skill holds the rules that are specific to that. For command syntax and the import of each source, use the portable Skill and the normative docs:

- `skills/agent-run-tracker/SKILL.md`
- `skills/agent-run-tracker/references/ingestion.md`
- `skills/agent-run-tracker/references/reconciliation.md`
- `docs/architecture.md` and `docs/registry.md`

Target dataset: `agent-run-tracker` (`gh:illusion-tech/agent-run-tracker`) on `illusion-tech/laneflow-agent-runs`, isolated under `data/v1/repos/agent-run-tracker/`.

## 1. Local Switch (`art.telemetry.enabled`)

Before starting substantive work for an Issue or PR, read **only** this repository's shared local config (never global or system scopes—a global `true` must not opt this repository in):

```sh
git config --local --bool --get art.telemetry.enabled
```

If `extensions.worktreeConfig` is enabled, read and write `<git-common-dir>/config` via `--file` instead of `--local` so linked worktrees share one setting.

| Result | Action |
| :--- | :--- |
| `true` | Verify dogfooding prerequisites (§2), then record the Run (§3). |
| `false` | Skip telemetry silently; do not prompt, read logs, or write records. |
| unset (exit `1`) | Apply the fresh-clone fallback (`AGENT_RUN_TRACKER_TELEMETRY`) in `AGENTS.md`: only a value whose source you confirmed as the developer's own environment counts, for this session only and never written to the local config; then act as the matching row. With no answer from it, explain purpose, privacy boundaries (redacted metadata only, no prompts/paths/actual bills), and persistence (`git config --local art.telemetry.enabled`; in a clone that will be discarded, `AGENT_RUN_TRACKER_TELEMETRY` in the developer's own environment), then ask the developer. Skip without setting `false` only in an unattended session as `AGENTS.md` defines it: a cloud, remote, or agent-platform session where the developer can answer is attended. |
| invalid / error (other non-zero exit) | Report the config error, leave the config untouched, skip telemetry, and continue the primary task. |

Read the publishing preference with the same `--local` (or common-dir `--file`) scope:

```sh
git config --local --get art.telemetry.publish
```

| Value | Meaning |
| :--- | :--- |
| `pr` | Public data repo: preview and publish with `--via pr`. Enabling `--auto-merge` requires separate explicit authorization (§3.6). |
| `push` | Private data repo: preview and publish with `--via push`. |
| `local` | Keep records locally; do not call `art publish`. |
| unset (exit `1`) | Read `AGENT_RUN_TRACKER_TELEMETRY_PUBLISH` under the fresh-clone fallback rules in `AGENTS.md`: only when its source is confirmed as the developer's own environment does `pr`, `push`, or `local` count as their mode preference, for this session only, not written to the local config and named as the source in your reply. It authorizes no publish by itself. Any other non-empty value from a confirmed source is a config error (row below): name the variable and the allowed values without repeating its value. If it is not set, empty, or of unconfirmed source, stop before publishing and ask the developer which mode to configure locally. |
| invalid / error | Do not publish; report the config error and continue the primary task. |

## 2. Dogfooding Red Lines

1. **Verify trusted release provenance before use.** If any step fails, or the match cannot be confirmed, skip recording.
   - **Pin**: confirm that the fetch URL of the data repository's `origin` is `illusion-tech/laneflow-agent-runs`. Then read the pin from its latest `main` (`git fetch origin main`, then `git show origin/main:art-version.json`) and check the file against the rules in that repository's README. Never read the working tree, and use another revision only when a maintainer explicitly approves it.
   - **Executable**: confirm that the `art` on `PATH` (`Get-Command art` or `which art`) matches that release, as `skills/agent-run-tracker/SKILL.md#check-or-install-the-cli` describes. A build provenance attestation that verifies against the pinned commit proves the source. The build origin that the executable reports is only self-reported.
   - Install or replace it only when needed and authorized.
2. **Always pass `--repo agent-run-tracker --data-repo "$data"` explicitly** on every command that accepts them. Do not rely on global `~/.config/art/config.json` defaults, which may point at another project (such as `laneflow`).
3. **Inspect `<git-dir>/art/active-run.json` read-only before every `run status` call.** Only run `art --json run status` when no pointer exists or its `data_repo` and `repo` match the approved `$data` and `agent-run-tracker`.
4. **Never copy local absolute paths** into Issues, PRs, commits, or published records.

## 3. Run Lifecycle

### 3.1 Start

Check `art --json ingest capabilities --harness "$harness"`. If the trusted release returns `supported: false` and empty `sources`, follow §4.1. Verify that `run status` returns `active: null`, then start:

```sh
art --json --repo agent-run-tracker --data-repo "$data" run start \
  --task "gh:illusion-tech/agent-run-tracker#<issue>" \
  --role <implementation|review|research|verification|triage> \
  --harness <canonical-harness-id>
```

For a PR without an Issue, such as a release PR, start without `--task` and link the PR number with `run link-task` once the PR exists.

Record the returned `run_id`, and save the session's starting position (step, ordinal or timestamp) locally before any log import.

### 3.2 Commit

Place `Agent-Run: <run_id>` immediately after `Model:` and before `Refs: #<issue>`, only when both `Harness:` and `Model:` are independently evidenced and registered (see `.agents/skills/art-governance/SKILL.md`). For **every** commit that carries this Run's trailer, verify the OID and pass `--oid` explicitly. Without `--oid`, the command links `HEAD` and misses the earlier commits of a branch that was rebased:

```sh
art --json --repo agent-run-tracker --data-repo "$data" run link-commit --oid "$oid"
```

Read back `run_id` and `original_oid` from the JSON response. This records the commit before the merge. `sync pr` later maps `original_oid` to `main_oid`.

### 3.3 Import (needs explicit authorization)

Follow `skills/agent-run-tracker/references/ingestion.md`. Preview with `art --json ingest inspect` first, and verify the bounds, `observed_models`, zero `redaction_violations` and the pending counts. Then import exactly the same range, without `--finalize` while the session is still active.

When the trusted pin supports direct confirmation, include the data repository, dataset, Run and month in the preview. Keep its `selection` local and pass it to `--expect-selection` for that file. Review changed evidence again. Keep the evidence requirements of hosted T3 imports.

### 3.4 End

End every Run, whether it succeeded, failed, was cancelled or was aborted, with truthful `--completeness` and `--gap-reason`, such as `missing_usage` if no log was imported. Confirm that `run status` shows `active: null`.

### 3.5 Sync after the merge

1. Inspect an existing `prs/<bucket>/pr-<number>.json` first.
2. Sync the verified commit mappings of the PR with `art sync pr --repo agent-run-tracker --data-repo "$data" ...`, with `--rework-rounds` and `--first-review-passed` when evidenced.
3. Verify with `art --repo agent-run-tracker --data-repo "$data" report doctor --json`, using an in-memory cache or a disposable scratch `--db`.

### 3.6 Preview and publish

**Mode.** Start from this session's effective publishing mode as §1 resolves it: the local `art.telemetry.publish` when it is set, otherwise a confirmed `AGENT_RUN_TRACKER_TELEMETRY_PUBLISH`. If the mode is `local`, absent (including a fallback of unconfirmed source) or invalid, stop and do not publish. A mode is only a preference: `pr` or `push` still needs the developer's authorization for this publish.

**Preview.** Refresh `origin/main` in the data repository. Use the **same** `$via` (`pr` or `push`), remote and target branch for the preview and the publish; a `--via pr` preview never authorizes `--via push`:

```sh
art --json --repo agent-run-tracker --data-repo "$data" publish \
  --task "gh:illusion-tech/agent-run-tracker#<issue>" --via "$via" --dry-run
```

**Review the full candidate before you ask for authorization.** The directory prefix alone is not enough:

- Verify `base_current: true`, and that the data repository's `origin` has exactly one fetch URL and one push URL, both of `illusion-tech/laneflow-agent-runs` (`git remote get-url --all` and `--push --all`).
- `publish --task` includes **all** Runs linked to the task, shared Runs too, plus the PR, task and link records. Verify every selected Run ID, and inspect the actual diff of every selected file. If only one Run is authorized, use `--run <run_id>`, which omits the PR, task and link records.
- `--dry-run` stops before it builds the candidate and runs the full and baseline validation, and the real `art publish` fetches and reads the files again. If the base or a file changes, review again.

When the trusted pin returns a top-level `selection`, preview with the exact intended merge options as well. After explicit approval, replace `--dry-run` with `--expect-scope "$selection"`. A stale confirmation requires another review. Never remove the guard to retry. With an older pin, report the missing protection before relying on a preview.

**Auto-merge needs its own authorization.** In `pr` mode, permission to open or update a PR does not cover enabling or keeping auto-merge. Add `--auto-merge` only when it is explicitly approved. Leaving the flag out does **not** turn off auto-merge that is already on (see Publication in `docs/cli-design.md`), and `art publish` pushes before it handles the PR. So when only updating a PR is authorized, inspect every open PR on the publish branch **before you run `art publish`**, as `skills/agent-run-tracker/references/reconciliation.md#check-the-affected-pull-requests` describes. If auto-merge is on, a PR is in the merge queue, or the list or a state cannot be confirmed in full, **stop before pushing** and obtain explicit confirmation from the developer. `art` makes part of this check itself (#159): `art publish --via pr` refuses before the push to update a branch whose open PR in the data repository, into any base, has auto-merge on or is in the merge queue, unless that PR targets the baseline and `--auto-merge` was given; with or without it, one whose merge queue it cannot read (REST-only sessions); and any existing branch of a fork. That refusal is not a confirmation to retry with `--auto-merge`. The manual check stays required whenever the data repository has forks: `art` does not see a PR from the data repository into one of its forks.

**Dataset migrations** follow the data repository's README, and their own PR reports `datasets_changed` by design. The first data PR of the newly declared dataset is the one that must pass. Before you publish it, review the full staged diff in an isolated checkout of the exact base, and run the pinned `art validate . --base <base>` on that candidate. When it passes `validate` and `data-scope`, link it from the migration PR.

Never bypass `art publish` or rewrite published records.

## 4. Tracking Registry and Adapter Gaps

### 4.1 Unsupported Harness

This applies when the trusted release returns `supported: false` and empty `sources` for a registered harness, and the cause is not an outdated CLI, a query error or a missing file:

1. In an authorized idle worktree (`run status` shows `active: null`), start a Run as in §3.1 and link any real commits. Skip the log import, and never fabricate usage. If no Run is authorized, skip `run start`, and **never** call `run end` without an active Run.
2. When work finishes, end **that** Run with its actual outcome `--status <succeeded|failed|cancelled|aborted|incomplete>` and `--completeness partial --gap-reason unsupported_harness_adapter`.
3. Search `illusion-tech/agent-run-tracker` issues for `"<harness_id>"` (`--state all`).
4. If none exists, ask or file an Issue noting `harness_id`, evidenced `harness_version`, surface, OS, observed log/OTel/CLI format, and missing contract fields (no local paths or log contents).

### 4.2 Unregistered Observed Models

This applies when `ingest inspect` or `report doctor` reports a new entry in `unregistered_models`, such as an execution-turn model of a harness that uses several models:

1. Search `illusion-tech/agent-run-tracker` issues for the model name (`--state all`).
2. If none exists, file a tracking Issue with the developer's authorization. It contains **only** non-sensitive observed facts: `raw_model_id`, source adapter, harness ID, and published Run or PR evidence if any. Add the checklist of `docs/registry.md` §3 and §4: whether the model belongs in `local_models`, models.dev or `aliases`, and whether the vendor publishes a price. Never guess an alias, and never treat an unknown rate as `0.0`.

## 5. Prohibitions

- Never commit or publish raw logs, prompts, messages, tool outputs, command arguments, derived SQLite caches, local absolute paths, secrets, or actual bills.
- Never write volatile metrics (tokens, duration, cost, `Effort:`) into commit messages.
- Never use an unreleased `target/` build of `art` to write shared telemetry records.
- Never bypass `art publish` or modify/delete already-published Run files.
