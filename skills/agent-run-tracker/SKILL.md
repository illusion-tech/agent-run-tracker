---
name: agent-run-tracker
description: Use art to check harness, runtime and model IDs offline, inspect an approved log, track work across T3 engines or diagnose a report. Record only when the user or an authorized repository policy requests tracking.
---

# Agent Run Tracker

Use the smallest operation the user authorized. Reading a report needs
no Run. Starting a Run, reading a private file, importing evidence and
publishing records are separate decisions. A repository can authorize
tracking without authorizing log access or publication. If permission or
ownership is unclear, pause that operation and continue the underlying
work. Keep raw logs, prompts, paths and local selections private.

| Goal | Procedure |
| --- | --- |
| Install | [CLI and complete Skill](references/installation.md) |
| Check an ID | [Look up and verify](#check-identity-offline) offline |
| Answer a question about recorded work | [Read a report](#read-a-report) |
| Track a task | [Bind the destination](#bind-the-worktree-and-destination) → [preflight](#check-the-workflow) → [register once](#start-or-resume) |
| Import approved evidence | [Direct reader](references/ingestion.md#choose-a-reader) · [T3 timeline](references/t3.md#collect-a-t3-task-across-engines) |
| Verify stored T3 requests | [Backfill receipts](references/t3.md#verify-an-ended-backfill) when advertised by the installed reader |
| Resume collection | [Checkpoints](references/t3.md#resume-a-long-collection) · [Saved Run](references/recovery.md#recover-a-saved-run) |
| Recover a failed operation | [Diagnostics and receipts](references/reconciliation.md#handle-errors-locally) |
| Switch executors | [Handoff or backfill](references/ingestion.md#transfer-control-or-register-missed-work) |
| Finish work | [Check readiness](references/ingestion.md#finish-once) · [No issue or PR](references/recovery.md#release-an-unlinked-run-locally) |
| Share approved records | [Review and publish](references/publication.md#publish-authorized-records) |

Use `art --json describe <command>` for the installed syntax, result
variants and side effects. Use `--lang en` or `--lang zh-CN` for people.
Branch on structured fields and exit codes in automation. Check the final
stderr object after any warnings. Keep earlier stdout receipts on failure.
A failed command can have completed a write.

## Read a report

Use the approved data root, dataset and work item. With ART 0.13.0,
start small and expand only the details needed.

```sh
art --json --repo "$repo" --data-repo "$data" report task "$task" --fields total_runs,total_tokens,metric_coverage.total_tokens
art --json --repo "$repo" --data-repo "$data" report runs "$task" --unmeasured
```

An unknown total is `null`. Report observed usage as a lower bound
when appropriate. Check the [metric and membership scope](references/reconciliation.md#read-full-results)
before summing costs or comparing tasks. A merged PR alone cannot
prove acceptance.

<a id="install-a-prebuilt-binary"></a><a id="install-from-source"></a>

## Check or install the CLI

Match the project pin and the [installation guide](references/installation.md).
Read `art --json version`. Require the pinned version plus either
`source: git` with the exact commit and `dirty: false` or `source: crates_io`
where project policy accepts it. A different registry, a local package or
an unknown origin does not qualify. Build metadata is self-reported.
[Verify provenance](references/installation.md#install-a-prebuilt-binary)
when required. Install or replace a binary only with authorization.

These instructions use ART 0.13.0. For a project pinned to an older
release, probe each command's `--help`. Keep the original target and
[recover conservatively](#record-and-verify) if a guard is missing.

## Check identity offline

```sh
art --json registry lookup --harness "T3 Code" --runtime Codex
art --json registry check --harness t3tools/t3code/desktop --runtime openai/codex
```

Use independently verified identities from this session. A harness
identifies the entry surface, a runtime identifies the engine, and a
model needs its own evidence. Check `--model` separately when known.
A candidate or alias can guide a lookup. Only exact IDs pass validation.
Never infer execution from configuration, a directory or an example.

## Discover a source before recording

Check `art --json ingest capabilities --harness "$harness"`. Add
`--runtime "$runtime"` for T3. This opens no log. Respect `inspect_only`,
check the matching reader and [check each workflow](references/ingestion.md#check-a-workflow-offline).
An absent workflow declaration means `undeclared` even if a reader exists.
Verify `input_checked` separately.

- **Direct session.** [Choose the reader](references/ingestion.md#choose-a-reader)
  and record the starting boundary locally. [Locate](references/locating.md)
  only authorized files when the reader supports it.
- **T3.** Check `timeline.pages.schema_version` before using
  `ingest t3 --pages --plan`. Verify the engine, provider instance and
  native session at every switch. Never relabel a hosted session as direct.
- **Codex process.** Check [metering](references/sources/codex_cli_jsonl.md#verified-process-metering)
  before selecting the primary log.

## Bind the worktree and destination

Use `git rev-parse --show-toplevel` and `git rev-parse --git-dir` in the
business worktree. Set `$data` to the approved absolute data root outside
that tree. Use `$repo` for the dataset key as declared in
`data/v1/datasets.json`. Verify the work item belongs to that declaration.
A task ID alone cannot select a destination.

Pass `--repo` and `--data-repo` explicitly. No initialization is needed.
`art init` replaces the selected defaults and requires authorization.
Keep configuration and its sibling `producers.json` private.

## Check the workflow

Before opening any logs, [bind the destination](#bind-the-worktree-and-destination)
and [verify the actual identities](#check-identity-offline). In the business
worktree run one offline check per work item. Omit an unknown direct runtime.
T3 requires the actual runtime.

```sh
art --json --data-repo "$data" --repo "$repo" preflight \
  --task "$task" --harness "$harness" --runtime "$runtime"
```

To check your own saved receipt, add `--expect-run "$run" --year-month "$month"`
using the original storage month. Never take the ID from the pointer as
proof that you own it. A task may be shared by different sessions.

Read `preflight_schema_version`, `checks`, all `reasons` and the prerequisites
in `actions`. Exit 0 includes `stop`. Pause tracking on a failure, unknown
schema or decision, or an unresolved prerequisite. These four examples
show selected fields from independent receipts for an idle worktree,
a possible continuation, an ended Run awaiting cleanup and a conflict.

```json
[
  {"preflight_schema_version":1,"decision":"start","reasons":["worktree_idle"],"actions":[{"kind":"start_run","requires":["tracking_authorized","recheck_on_write"]}]},
  {"preflight_schema_version":1,"decision":"resume_candidate","reasons":["session_continuity_required"],"actions":[{"kind":"verify_session","requires":["original_receipt","independent_continuity_evidence","recheck_on_write"]}]},
  {"preflight_schema_version":1,"decision":"review_cleanup","reasons":["ended_pending_cleanup"],"actions":[{"kind":"verify_before_clear_ended","requires":["owner_confirmed","terminal_rechecked","expected_run_id"]}]},
  {"preflight_schema_version":1,"decision":"stop","reasons":["target_conflict"],"actions":[{"kind":"verify_target","requires":[]}]}
]
```

- Check the declared repository in `target`. An empty report cannot confirm
  the dataset. For `target_conflict`, leave both destinations alone.
  `run status` can open the pointer's destination even with explicit flags.
- For `draft_pending`, stop and [check the local confirmation](references/recovery.md#release-an-unlinked-run-locally).
  A task link alone cannot confirm that recovery finished.
- Check `art_pin.status`. `absent` means no pin was found. A matching
  version alone does not establish provenance. Resolve `unconfirmed`,
  `mismatched` or `invalid` before tracking. The check reads only available
  Git objects. It cannot tell whether the remote has moved.
- With `start`, check consent and [source support](#discover-a-source-before-recording).
  Preflight opens no log. With `verify_owner` or `resume_candidate`, verify
  the receipt, role, task and session independently. With `occupied`, leave
  the Run alone. Use another worktree for parallel work.
- With `review_handoff`, recover only the [confirmed transfer](references/ingestion.md#transfer-control-or-register-missed-work).
  With `review_cleanup`, [verify the end](references/recovery.md#clear-a-pointer-after-end).
  With `review_deferred`, verify the original owner and authorized source
  before finalizing. Check `deferred.matches` even alongside a newer Run.
  Keep each original ID and month separate.

On an older build without `preflight` (check `art --json describe preflight`),
verify the local pointer's destination before using `run status`. Verify
the declaration, pin, readers and deferred work separately. If you cannot
verify ownership, stop tracking and continue the underlying work.

## Start or resume

Use one worktree per active Run. A continuation requires an independent
match on ID, month, role, task, session, harness and destination. Never
edit a pointer or end another executor's Run. Use
[handoff](references/ingestion.md#transfer-control-or-register-missed-work)
after the prior executor releases control.

For new work, retain the verified first boundary. A task's first request
can precede `run start`. Use the source's unit (message sequence, step,
ordinal, request time or whole turn). For session events, save the prior
Run's end time if present.

Start once. Use `gh:<owner>/<repo>#<number>` for `$task` and repeat
`--task` for other verified work items. Omit it for unlinked work.
Use the actual `$role`. Supply the engine for T3 and omit the runtime flag
for an unknown direct engine. Pass versions only when independently known.

```sh
art --json --repo "$repo" --data-repo "$data" run start --task "$task" --role "$role" --harness "$harness" --runtime "$runtime"
```

Keep `run_id` as `$run` and `year_month` as `$month`. Verify the returned
target and active pointer. Reconcile an uncertain activation or missing
receipt before retrying. Never start a second Run to recover the first.

## Record and verify

1. **Keep the owner fixed.** Use `--expect-run "$run"` from the first
   active-pointer write. An explicit `--run "$run" --year-month "$month"`
   selects a saved Run independently. Never combine both selectors.
2. **Link the work.** Use `run link-task --task "$task" --expect-run "$run"`
   for a later work item and `run link-commit --oid "$oid" --expect-run "$run"`
   after each verified commit. Follow the project's attribution policy.
3. **Review the selection.** [Inspect the exact range](references/ingestion.md#inspect-before-writing)
   and confirm the same input and target with `--expect-selection`.
   Keep any required hosted evidence. Check late results on the original Run.
4. **End once.** Verify ownership and [check readiness](references/ingestion.md#finish-once).
   Pass `--require-ready` and the original ID. Use the actual status and
   supported declaration. Without a task, [review a local disposition](references/recovery.md#release-an-unlinked-run-locally).
5. **Verify before sharing.** [Validate and sync](references/reconciliation.md#check-the-data-and-reports).
   Review every selected file, destination and merge option, then obtain
   publication approval. Confirm the reviewed top-level selection with
   `--expect-scope`. Auto-merge needs its own approval.

**Older writer procedure.** When `--expect-run` is unavailable, use
the explicit original destination, Run and month where supported.
An explicit end needs [separate pointer cleanup](references/recovery.md#clear-a-pointer-after-end).
Keep exclusive control for pointer-only operations such as `defer`.
If a guard is unavailable or a write may have completed,
[verify the original receipt](references/recovery.md#recover-a-lost-receipt).
Never remove a supported guard to retry.
