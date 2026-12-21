---
name: art-telemetry
description: Optional dogfooded AI agent run telemetry for agent-run-tracker development. Checks art.telemetry.enabled, enforces using the released art binary pinned by the data repository, explicitly selects --repo agent-run-tracker, tracks Run lifecycle and PR publishing, and files Issues for unsupported harnesses or unregistered observed models.
---

# ART Development Telemetry

This skill covers **repo-internal dogfooding** of `art` while developing `agent-run-tracker`. For command syntax and source-specific import details, defer to the portable Skill and normative docs:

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

1. **Verify trusted release provenance before use.** Read the pin from the latest `main` of the data repository's `origin`, after confirming that its fetch URL is `illusion-tech/laneflow-agent-runs` (`git fetch origin main`, then `git show origin/main:art-version.json`); use another revision only when a maintainer explicitly approves it, and never the working tree. Check the file against the rules in that repository's README. Then confirm that the executable resolved on `PATH` (e.g., `Get-Command art` or `which art`) matches that release as `skills/agent-run-tracker/SKILL.md#check-or-install-the-cli` describes; an executable whose build provenance attestation verifies against the pinned commit, as that section shows, is a trusted source, while the build origin it reports is self-reported. Install or replace it only when needed and authorized. If the pin is missing or invalid, or the match cannot be confirmed, skip recording.
2. **Always pass `--repo agent-run-tracker --data-repo "$data"` explicitly** on every command that accepts them. Do not rely on global `~/.config/art/config.json` defaults, which may point at another project (such as `laneflow`).
3. **Inspect `<git-dir>/art/active-run.json` read-only before every `run status` call.** Only run `art --json run status` when no pointer exists or its `data_repo` and `repo` match the approved `$data` and `agent-run-tracker`.
4. **Never copy local absolute paths** into Issues, PRs, commits, or published records.

## 3. Run Lifecycle

1. **Start**: Check `art --json ingest capabilities --harness "$harness"` (if the trusted release binary returns `supported: false` and empty `sources`, follow §4.1). Verify `run status` returns `active: null`, then start:

   ```sh
   art --json --repo agent-run-tracker --data-repo "$data" run start \
     --task "gh:illusion-tech/agent-run-tracker#<issue>" \
     --role <implementation|review|research|verification|triage> \
     --harness <canonical-harness-id>
   ```

   Record the returned `run_id` and save the session's starting position (step/ordinal/timestamp) locally before any log import.
2. **Commit**: Place `Agent-Run: <run_id>` immediately after `Model:` and before `Refs: #<issue>` only when both `Harness:` and `Model:` are independently evidenced and registered (see `.agents/skills/art-governance/SKILL.md`). For **every** commit carrying this Run's trailer, verify the OID and pass `--oid` explicitly—omitting `--oid` falls back to `HEAD` and misses earlier rewritten commits after a multi-commit rebase:

   ```sh
   art --json --repo agent-run-tracker --data-repo "$data" run link-commit --oid "$oid"
   ```

   Read back `run_id` and `original_oid` from the JSON response. This records the pre-merge `original_oid` link; post-merge `original_oid -> main_oid` mapping is handled separately by `sync pr`.
3. **Import (with explicit authorization)**: Follow `skills/agent-run-tracker/references/ingestion.md` to preview with `art --json ingest inspect` first, verify bounds, `observed_models`, zero `redaction_violations`, and pending counts, then import the exact same range without `--finalize` while the session is still active.
4. **End**: End every Run (succeeded, failed, cancelled, or aborted) with truthful `--completeness` and `--gap-reason` (e.g., `missing_usage` if no log was imported). Confirm `run status` shows `active: null`.
5. **Post-merge sync & doctor**: After merge, inspect any existing `prs/<bucket>/pr-<number>.json` first, sync verified PR commit mappings (with `--rework-rounds` and `--first-review-passed` when evidenced) using `art sync pr --repo agent-run-tracker --data-repo "$data" ...`, then verify with `art --repo agent-run-tracker --data-repo "$data" report doctor --json` (using in-memory cache or a disposable scratch `--db`).
6. **Preview & publish**: Branch first on this session's effective publishing mode as §1 resolves it: the local `art.telemetry.publish` when it is set, otherwise a confirmed `AGENT_RUN_TRACKER_TELEMETRY_PUBLISH`. If the mode is `local`, absent (including a fallback of unconfirmed source), or invalid, stop and do not publish. A mode is only a preference: `pr` or `push` still needs the developer's authorization for this publish. Otherwise refresh `origin/main` in the data repo and use the **same** `$via` (`pr` or `push`), remote, and target branch for both preview and publish (a `--via pr` preview never authorizes `--via push`):

   ```sh
   art --json --repo agent-run-tracker --data-repo "$data" publish \
     --task "gh:illusion-tech/agent-run-tracker#<issue>" --via "$via" --dry-run
   ```

   Review the full candidate before asking for publish authorization—directory prefix alone is insufficient:

   - Verify the data repo's actual `origin` fetch/push destination and `base_current: true`.
   - `publish --task` includes **all** Runs linked to the task (including shared Runs) plus PR, task, and link records. Verify every selected Run ID and inspect the actual contents/diff of every selected file (if only a single Run is authorized, use `--run <run_id>`, noting that `--run` omits PR/task/link records).
   - **Dry-run boundary (`art 0.8.0`)**: `--dry-run` returns before building the publish candidate and running full/baseline validation; real `art publish` re-fetches and re-reads files. If the base or file contents change, re-review. A dataset migration follows the data repository's README, and its own PR reports `datasets_changed` by design. The first data PR of the newly declared dataset is the one that must pass: before publishing it, review the full staged diff in an isolated checkout of the exact base and run the pinned `art validate . --base <base>` on that candidate. When it passes `validate` and `data-scope`, link it from the migration PR.
   - **Separate `--auto-merge` authorization & pre-push reused-PR check**: In `pr` mode, opening or updating a PR does not authorize enabling or keeping auto-merge; add `--auto-merge` only when explicitly approved. Because `art publish` pushes to the publish branch before handling the PR—and omitting `--auto-merge` does **not** turn off an already-enabled flag (see `docs/cli-design.md`, Publication)—when only updating a PR is authorized, inspect any open PR on the target publish branch **before running `art publish` (before pushing)**; if auto-merge is already enabled or the PR is already in the merge queue, **stop before pushing** and obtain explicit developer confirmation first.
   - Never bypass `art publish` or rewrite published records.

## 4. Tracking Registry and Adapter Gaps

### 4.1 Unsupported Harness

When the trusted release binary returns `supported: false` and empty `sources` from `ingest capabilities` for a registered harness (not due to an outdated CLI, query error, or missing file):

1. On an authorized idle worktree (`run status` shows `active: null`), start a Run with `run start` (`--task`, `--role`, `--harness`) and link any real commits with `run link-commit --oid "$oid"`. Skip log import and never fabricate usage metrics. (If no Run is authorized, skip `run start` and **never** call `run end` without an active Run.)
2. When work finishes, end **that** Run with its actual outcome `--status <succeeded|failed|cancelled|aborted|incomplete>` and `--completeness partial --gap-reason unsupported_harness_adapter`.
3. Search `illusion-tech/agent-run-tracker` issues for `"<harness_id>"` (`--state all`).
4. If none exists, ask or file an Issue noting `harness_id`, evidenced `harness_version`, surface, OS, observed log/OTel/CLI format, and missing contract fields (no local paths or log contents).

### 4.2 Unregistered Observed Models

When `ingest inspect` or `report doctor` reports a new entry in `unregistered_models` (for example, an execution-turn model observed in a multi-model harness):

1. Search `illusion-tech/agent-run-tracker` issues for the model name (`--state all`).
2. If none exists, with developer authorization file a tracking Issue containing **only** non-sensitive observed facts: `raw_model_id`, source adapter, harness ID, published Run/PR evidence if any, and the verification checklist per `docs/registry.md` §3–4 (determine whether it belongs in `local_models`, `models.dev`, or `aliases`, and add dated public reference prices to `registry/data/pricelist.json` only if officially published — never guess aliases or treat unknown rates as `0.0`).

## 5. Prohibitions

- Never commit or publish raw logs, prompts, messages, tool outputs, command arguments, derived SQLite caches, local absolute paths, secrets, or actual bills.
- Never write volatile metrics (tokens, duration, cost, `Effort:`) into commit messages.
- Never use an unreleased `target/` build of `art` to write shared telemetry records.
- Never bypass `art publish` or modify/delete already-published Run files.
