---
name: art-telemetry
description: Record authorized ART development Runs using the pinned CLI. Opting in covers this session's own usage. Verify the data repository, scope and publication decision separately.
---

# ART development telemetry

Use this procedure only for work on `agent-run-tracker`. The public
destination is the `agent-run-tracker` dataset in
`illusion-tech/laneflow-agent-runs`. Its work items belong to
`gh:illusion-tech/agent-run-tracker`. Follow the [portable Skill](../../../skills/agent-run-tracker/SKILL.md)
for reader-specific commands.

## 1. Local switch (`art.telemetry.enabled`)

Apply the [shared opt-in rules](../../../AGENTS.md#telemetry-opt-in-check)
first. Continue only for a confirmed `true`. The setting persists in this
clone's shared local Git config.

### Consent scope

When asking, explain that ART reads this session's log or events and
records redacted task links, timestamps, outcomes, usage, models and tool
metadata. Prompts, messages, tool arguments, paths and actual bills stay
private. Nothing is published without a separate approval.

| Operation | Consent |
| --- | --- |
| Record this session's Runs, commits and outcomes | Covered by the opt-in |
| Read this session's own log or events and import its redacted usage, model and tool metadata locally | Covered by the opt-in for work that [began after consent](#consent-boundary). Do not ask again. |
| Read another session, a delegated child, a compaction log or any other additional source | Ask, naming the source. A file or database that mixes sessions counts as one: a `--session` filter limits what is written, not what is read. |
| Publish records, or enable auto-merge | Ask for each, as in [section 3.6](#36-preview-and-publish) |

A setting that was already `true` may predate this scope. In the first
reply, state that this session's usage will be collected and that the
developer can decline. Continue without waiting for an answer.

An explicit refusal, earlier or later, overrides a stored `true`. Stop
reading and importing from then on. If nothing was imported, end the Run
with `missing_usage`. If usage was already recorded, keep it, declare the
remaining gap and never describe it as uncollected.

### Publication mode

Read `git config --local --get art.telemetry.publish` in the same shared
scope, using `--file` for worktree config as above. If absent,
apply the [same provenance checks](../../../AGENTS.md#fresh-clone-fallback)
to `AGENT_RUN_TRACKER_TELEMETRY_PUBLISH`. In the first reply, identify a confirmed
environment preference and its source. Never echo invalid values. Report
the variable name and the allowed modes instead.

| Mode | Effect after separate publication approval |
| --- | --- |
| `pr` | Prepare a data PR with `--via pr`. Auto-merge needs explicit approval. |
| `push` | Use `--via push` only for an authorized private destination. |
| `local` | Keep records locally. Do not publish. |
| Unset or invalid | Do not publish. Report a configuration error if invalid. Ask for the preferred mode before any publication if unset. |

A preference alone grants no upload permission. Keep the primary task
moving if any telemetry step is unavailable.

## 2. Dogfooding red lines

1. Verify the data repository's `origin` fetch URL names
   `illusion-tech/laneflow-agent-runs`. Run `git -C "$data" fetch origin main`
   and read `git -C "$data" show origin/main:art-version.json`. Check the
   file against that repository's README. Use a different revision only
   with explicit maintainer approval. Never trust the working copy's pin.
2. Locate `art` on `PATH`. Verify the [pinned version and build origin](../../../skills/agent-run-tracker/SKILL.md#check-or-install-the-cli).
   A verified release attestation proves the source. Reported metadata
   alone is self-reported. Skip recording if the match cannot be confirmed.
   Replace the installation only with authorization.
3. Pass `--repo agent-run-tracker --data-repo "$data"` on every command
   that accepts them, even if the user's defaults point to another project.
4. Keep local absolute paths out of Issues, PRs, commits and public data.
5. Before **every** `run status`, inspect `<git-dir>/art/active-run.json`
   read-only. Continue only if absent or if its resolved data root and
   dataset match the approved destination. Verify the saved Run ID before
   writing. Never edit or delete a pointer manually.

## 3. Run lifecycle

### 3.1 Start

Verify the actual harness with `ingest capabilities`. For an unsupported
reader follow [section 4.1](#41-unsupported-harness). Check `preflight`
when available. Confirm `run status` returns `active: null`. Start once.

```sh
art --json --repo agent-run-tracker --data-repo "$data" run start \
  --task "gh:illusion-tech/agent-run-tracker#$issue" --role "$role" --harness "$harness"
```

Add the verified runtime for hosted work. For a release PR without an
Issue, omit `--task` and link the PR number with `run link-task` when it
exists. Save the receipt's ID, storage month and original source boundary
locally. Use the verified role (implementation, review, research,
verification or triage).

### 3.2 Commit

Follow [commit attribution](../art-governance/SKILL.md#commit-convention).
For every commit carrying this Run's trailer, verify and link its full
original OID before merge. Read back `run_id` and `original_oid`.
Use the same Run guard on task and commit links.

```sh
art --json --repo agent-run-tracker --data-repo "$data" run link-commit \
  --oid "$oid" --expect-run "$run"
```

With an older pin lacking the guard, use `--run "$run" --year-month "$month"`
where supported. Resolve an uncertain outcome before repeating a write.

### 3.3 Import

The opt-in is the permission to read and import this session's own source.
Any other source needs its own authorization ([consent scope](#consent-scope)).
Import before the first publication of the Run. Follow
[the reader procedure](../../../skills/agent-run-tracker/references/ingestion.md#inspect-before-writing).
Stay within the [consent boundary](#consent-boundary).
Inspect the exact file, range, session, models and pending counts. Stop on
any redaction violation. Preserve hosted evidence requirements. On a
supporting pin, bind the direct preview to the destination, Run and month
and confirm its private `selection` with `--expect-selection`. Review changed
evidence again. Never finalize a growing file.

#### Consent boundary

Check two things separately: which content you may read, and which units
you may import. Permission to read a whole file does not make all of it
importable, and neither does being the same session. With a
new opt-in, note the reader's native position when the answer arrives, such
as the prompt, request, turn or ordinal that follows it. Import only units
of this Run that began after consent. This overrides reader defaults that
use no bounds or start at the first request of the task. `started_at_ms` of
the Run does not prove where a request or turn began. If the setting was
already `true` when the session began, the ordinary Run boundary applies.

| Evidence | Action |
| --- | --- |
| Requests finished while the question was open, and later ones can be selected | Set the lower bound at the first unit after consent. Check in the preview that no earlier unit is selected. |
| A request or turn spans the answer and cannot be split | Leave the whole unit out. Import the later units and declare `partial` with `uncertain_run_boundary`. |
| The reader takes only a whole file or session that includes earlier work, or the boundary cannot be proven | Import nothing. Declare `partial` with `missing_usage,uncertain_run_boundary`. |

Tell the developer what was left out and why. Do not ask again for the
units that consent already covers.

### 3.4 End

End this Run with its actual outcome even if the work failed or stopped.
Use `run readiness` and `--require-ready` when available. If the harness
has a supported reader, the developer has not declined and a selection
within the [consent boundary](#consent-boundary) can be proven, import that
usage first. Otherwise record `--completeness partial` with
`--gap-reason missing_usage` or the specific supported gap, and tell the
developer why usage is missing. Never import a wider range to avoid a gap.
Always retain the original ID. An explicit end
leaves the pointer in place. [Clear only a verified ended pointer](../../../skills/agent-run-tracker/references/recovery.md#clear-a-pointer-after-end).
Recheck the destination and verify `active: null`.

### 3.5 Sync after the merge

Inspect `prs/<bucket>/pr-<number>.json` first. Sync the verified mapping
from `original_oid` to `main_oid` with `art sync pr`. Supply rework rounds
and first-review outcome only with evidence. Check `art report doctor`
with an in-memory or disposable cache.

### 3.6 Preview and publish

For a configured publication mode, follow the
[publication checklist](../../../skills/agent-run-tracker/references/publication.md).
Refresh `origin/main` and preview with the intended remote, target,
mode and separately authorized merge options.

```sh
art --json --repo agent-run-tracker --data-repo "$data" publish \
  --task "$task" --via "$via" --dry-run
```

- Require `base_current: true` and exactly one fetch and one push URL,
  both for the approved repository. Check the actual diffs of **every**
  selected file and all linked Runs, including shared work. If only one
  Run is approved, select `--run` instead and preview again.
- Check every affected open PR before pushing, including other bases
  and forks. If auto-merge or queue state is active or unverified, stop
  unless the developer explicitly authorized the possible merge. Omitting
  `--auto-merge` does not disable an existing setting.
- Show the complete candidate and get approval. On a supporting pin,
  replace `--dry-run` with `--expect-scope "$selection"` using the
  top-level selection. On older pins report the missing guard. Review
  any changed base, file or option again. Never remove a guard to retry. Only the real publication
  validates the complete candidate against its baseline.
- For dataset migrations, use the data repository's README and a separate
  migration PR. Review the staged candidate in isolation on the exact
  base and verify the first data PR with pinned
  `art validate . --base <base>` and `data-scope`. Link the passing PR
  from the migration PR.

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
