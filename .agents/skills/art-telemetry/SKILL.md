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

Before starting substantive work for an Issue or PR, read the shared local switch in `<git-common-dir>/config`:

```sh
git config --bool --get art.telemetry.enabled
```

| Result | Action |
| :--- | :--- |
| `true` | Verify dogfooding prerequisites (§2), then record the Run (§3). |
| `false` | Skip telemetry silently; do not prompt, read logs, or write records. |
| unset (exit `1`) | Explain purpose, privacy boundaries (redacted metadata only, no prompts/paths/actual bills), and persistence (`git config art.telemetry.enabled`), then ask the developer. In unattended mode, skip without setting `false`. |

Publishing preference is stored in `git config art.telemetry.publish`:

| Value | Meaning |
| :--- | :--- |
| `pr` | Public data repo: `art publish --via pr --auto-merge` after previewing. |
| `push` | Private data repo: `art publish --via push` after previewing. |
| `local` | Keep records locally; do not call `art publish`. |

## 2. Dogfooding Red Lines

1. **Always use the released `art` binary matching the data repository's CI pin** (check `art --version` and compare with `.github/workflows/validate.yml` in the data repository). **Never** write to or validate a shared data repository using an unreleased dev build under `target/` from the branch being developed.
2. **Always pass `--repo agent-run-tracker --data-repo "$data"` explicitly** on every command that accepts them. Do not rely on global `~/.config/art/config.json` defaults, which may point at another project (such as `laneflow`).
3. **Inspect `<git-dir>/art/active-run.json` read-only before every `run status` call.** Only run `art --json run status` when no pointer exists or its `data_repo` and `repo` match the approved `$data` and `agent-run-tracker`.
4. **Never copy local absolute paths** into Issues, PRs, commits, or published records.

## 3. Run Lifecycle

1. **Start**: Check `art --json ingest capabilities --harness "$harness"` (if `supported: false` and `sources` is empty, see §4.1). Verify `run status` returns `active: null`, then start:

   ```sh
   art --json --repo agent-run-tracker --data-repo "$data" run start \
     --task "gh:illusion-tech/agent-run-tracker#<issue>" \
     --role <implementation|review|research|verification|triage> \
     --harness <canonical-harness-id>
   ```

   Record the returned `run_id` and save the session's starting position (step/ordinal/timestamp) locally before any log import.
2. **Commit**: Place `Agent-Run: <run_id>` immediately after `Model:` and before `Refs: #<issue>`, then link the verified commit OID:

   ```sh
   art --json --repo agent-run-tracker --data-repo "$data" run link-commit
   ```

   Re-link after rebasing if commit OIDs change.
3. **Import (with explicit authorization)**: Follow `skills/agent-run-tracker/references/ingestion.md` to preview with `art --json ingest inspect` first, verify bounds, `observed_models`, zero `redaction_violations`, and pending counts, then import the exact same range without `--finalize` while the session is still active.
4. **End**: End every Run (succeeded, failed, cancelled, or aborted) with truthful `--completeness` and `--gap-reason` (e.g., `missing_usage` if no log was imported). Confirm `run status` shows `active: null`.
5. **Post-merge sync & doctor**: After merge, inspect any existing `prs/<bucket>/pr-<number>.json` first, sync verified PR commit mappings (with `--rework-rounds` and `--first-review-passed` when evidenced) using `art sync pr --repo agent-run-tracker --data-repo "$data" ...`, then verify with `art --repo agent-run-tracker --data-repo "$data" report doctor --json` (using in-memory cache or a disposable scratch `--db`).
6. **Preview & publish**: Refresh `origin/main` in the data repo and run:

   ```sh
   art --json --repo agent-run-tracker --data-repo "$data" publish \
     --task "gh:illusion-tech/agent-run-tracker#<issue>" --via pr --dry-run
   ```

   Verify only the expected `data/v1/repos/agent-run-tracker/` files are selected. After authorization, run with `--auto-merge` (for `pr` mode) and report the resulting data PR URL. Never bypass `art publish` or rewrite published records.

## 4. Tracking Registry and Adapter Gaps

### 4.1 Unsupported Harness

When `ingest capabilities` succeeds with `supported: false` and empty `sources` for a registered harness (not due to an outdated CLI, query error, or missing file):

1. End the Run with `--completeness partial --gap-reason unsupported_harness_adapter`.
2. Search `illusion-tech/agent-run-tracker` issues for `"<harness_id>"` (`--state all`).
3. If none exists, ask or file an Issue noting `harness_id`, evidenced `harness_version`, surface, OS, observed log/OTel/CLI format, and missing contract fields (no local paths or log contents).

### 4.2 Unregistered Observed Models

When `ingest inspect` or `report doctor` reports a new entry in `unregistered_models` (for example, an execution-turn model observed in a multi-model harness):

1. Search `illusion-tech/agent-run-tracker` issues for the model name (`--state all`).
2. If none exists, with developer authorization file a tracking Issue containing **only** non-sensitive observed facts: `raw_model_id`, source adapter, harness ID, published Run/PR evidence if any, and the verification checklist per `docs/registry.md` §3–4 (determine whether it belongs in `local_models`, `models.dev`, or `aliases`, and add dated public reference prices to `registry/data/pricelist.json` only if officially published — never guess aliases or treat unknown rates as `0.0`).

## 5. Prohibitions

- Never commit or publish raw logs, prompts, messages, tool outputs, command arguments, derived SQLite caches, local absolute paths, secrets, or actual bills.
- Never write volatile metrics (tokens, duration, cost, `Effort:`) into commit messages.
- Never use an unreleased `target/` build of `art` to write shared telemetry records.
- Never bypass `art publish` or modify/delete already-published Run files.
