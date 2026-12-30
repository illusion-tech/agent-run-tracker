# `art` command reference

<a id="art-cli-design"></a>

Choose the operation below or inspect the installed binary with
`art --json describe <command>`. For a first Run, follow the
[worked example](../README.md#use-it-in-your-project). For automation,
start with [preflight](cli/preflight.md#workflow-preflight) and keep the [error contract](cli/diagnostics.md#5-exit-code-contract)
beside the command you call.

<a id="1-design-principles"></a>

## Before calling ART

- Each Git worktree has one active Run. Preflight and status do not reserve it.
- Bind writes to the verified destination and Run. Check the selection again
  when confirming an import or publication.
- Read the structured decision and coverage along with the exit status.
  An offline check can succeed with `decision: stop`.
- [Architecture](architecture.md) explains how ART stores evidence. The
  [upstream contract](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md)
  defines the event schema and redaction rules.

<a id="4-command-tree"></a>

## Command tree

| Reference | Commands |
| --- | --- |
| [Command description](cli/preflight.md#offline-command-description) | `describe [COMMAND]...` |
| [Workflow preflight](cli/preflight.md#workflow-preflight) | `preflight` |
| [Setup and validation](cli/setup.md#top-level-setup--validation) | `init`, `new-id`, `validate`, `version` |
| [`registry`](cli/configuration.md#registry) | `lookup`, `check`, `pricelist` |
| [`run`](cli/runs.md#run-lifecycle-art-run) | `start`, `status`, `shelve`, `abandon`, `drafts`, `resume`, `handoff`, `backfill`, `link-task`, `link-commit`, `readiness`, `checkpoints`, `end`, `defer`, `finalize`, `deferred`, `clear-ended`, `restore`, `list` |
| [`ingest`](cli/discovery.md#log-ingestion-art-ingest) | `capabilities`, `locate`, `inspect`, `evidence`, `t3`, `codex`, `claude-code`, `claude-code-otel`, `claude-code-events`, `antigravity`, `mcode`, `zcode`, `opencode`, `copilot-otel`, `copilot-session` |
| [`copilot`](cli/copilot.md#copilot-sources) | `watch`, `install-hooks` |
| [`sync`](cli/sync.md#synchronization-art-sync) | `pr`, `task`, `links`, `rebuild` |
| [`report`](cli/reports.md#reporting--diagnostics-art-report) | `task`, `runs`, `links`, `breakdown`, `compare`, `summary`, `doctor` |
| [`publish`](cli/publish.md#publication-art-publish) | `publish --via pr` or `publish --via push` |

## Configure and inspect

<a id="2-global-options--configuration-precedence"></a><a id="display-language"></a><a id="adding-a-language"></a><a id="destination-and-configuration"></a><a id="user-configuration"></a><a id="repository-keys"></a><a id="linked-record-directories"></a><a id="run-months"></a><a id="scope-of-validation"></a><a id="paths-that-are-not-utf-8"></a><a id="cache-file"></a><a id="registry"></a><a id="registry-discovery-and-checks"></a>

### [Global options and destinations](cli/configuration.md)

Choose the language, data directory and dataset. Check which settings take precedence and which paths ART can open.

<a id="3-worktree-active-run-pointer"></a><a id="guard-a-write-to-the-active-run"></a><a id="git-directory-discovery"></a><a id="if-the-data-branch-changes-during-an-import"></a><a id="startup-and-failure-recovery"></a><a id="release-a-pointer-after-the-run-ended"></a><a id="migrate-an-older-run-month"></a><a id="recover-an-older-windows-pointer"></a>

### [Active Run and recovery](cli/worktrees.md)

Inspect a pointer, guard a write by Run ID and recover a worktree after interruption.

<a id="workflow-preflight"></a><a id="reading-the-checks"></a><a id="offline-command-description"></a><a id="applying-constraints"></a>

### [Preflight and command discovery](cli/preflight.md)

Check where a command would act. Read the decision and prerequisites even when the command succeeds.

<a id="top-level-setup--validation"></a><a id="validation"></a><a id="build-origin"></a><a id="pinned-release"></a>

### [Setup, validation and versions](cli/setup.md)

Declare a dataset, validate a candidate against its baseline and verify the installed build.

## Manage work

<a id="run-lifecycle-art-run"></a><a id="run-identity-and-clocks"></a><a id="hand-off-a-worktree"></a><a id="register-missed-work"></a><a id="start-a-run"></a><a id="show-the-active-run"></a><a id="local-drafts"></a><a id="link-work-items"></a><a id="link-a-commit"></a>

### [Start, hand over and link work](cli/runs.md)

Register work once. Transfer ownership, record missed intervals, set aside unlinked work or attach a commit.
For an ended T3 backfill, [verify the original requests by source](cli/runs.md#verify-a-t3-backfill).

<a id="check-before-the-end"></a><a id="end-a-run"></a><a id="defer-the-end"></a><a id="finalize-a-deferred-run"></a><a id="list-deferred-runs"></a><a id="clear-the-pointer-of-an-ended-run"></a><a id="restore-a-run"></a><a id="list-runs"></a>

### [Readiness and closure](cli/end.md)

Distinguish the task outcome, the saved declaration and the evidence available now.

<a id="resume-a-checkpointed-collection"></a><a id="verify-sources-and-finish"></a>

### [Checkpointed collection](cli/checkpoints.md)

Resume Codex Desktop or T3 batches from local progress and verify the remaining tail.

## Collect evidence

<a id="log-ingestion-art-ingest"></a><a id="check-a-workflow-offline"></a><a id="locating-a-session"></a>

### [Choose a reader](cli/discovery.md)

Check source capabilities, native versions and workflow limits before opening a log.

<a id="explicit-imports"></a><a id="rules-of-every-import"></a><a id="pending-records"></a>

### [Import a session](cli/imports.md)

Choose a reader and range, then handle unfinished requests and late tool results.

<a id="verified-codex-process-metering"></a>

### [Codex process metering](cli/meter.md)

Connect a verified CLI process to native responses without counting both sources.

<a id="guarded-t3-imports"></a><a id="collect-a-t3-task-across-engines"></a><a id="plan-from-host-pages"></a><a id="use-an-existing-v5-projection"></a><a id="delegated-claude-code-threads"></a><a id="select-a-codex-turn-from-t3"></a>

### [Plan a T3 task](cli/t3.md)

Turn host pages into reviewed segments. Match each segment to its Run and native evidence.

<a id="import-a-verified-launch"></a><a id="evidence-rejection-codes"></a>

### [Verify a hosted launch](cli/launches.md)

Check the launch, native owner and selected range before confirming an import.

<a id="independent-request-evidence"></a><a id="request-outcomes-and-retries"></a>

### [Request evidence and outcomes](cli/evidence.md)

Reconcile independent evidence with existing requests, tool calls and retry edges.

<a id="member-attribution-and-corrections"></a><a id="work-results-and-handoffs"></a>

### [Members and work results](cli/members.md)

Assign work, correct an attribution and link outcomes to a fixed membership.

<a id="preview-identity-and-selection"></a><a id="confirm-a-direct-import"></a>

### [Preview and confirm an import](cli/preview.md)

Review the selected source, counts, range and destination. Repeat the preview if any input changes.

<a id="copilot-sources"></a>

### [Copilot collection](cli/copilot.md)

Set up local collection and reconcile the journal with the OpenTelemetry file.

## Sync and share

<a id="synchronization-art-sync"></a><a id="merged-pull-requests"></a><a id="work-items-without-a-pull-request"></a><a id="links"></a><a id="cache-rebuild"></a>

### [Sync work items and rebuild reports](cli/sync.md)

Map original commits to landed revisions, refresh work items and rebuild the cache.

<a id="publication-art-publish"></a>

### [Publish reviewed records](cli/publish.md)

Inspect each selected file and the destination. Confirm the exact reviewed scope after authorization.

## Read reports

<a id="reporting--diagnostics-art-report"></a><a id="output-formats"></a><a id="select-task-fields"></a><a id="task-summary-and-doctor"></a><a id="diagnose-a-rewrite-chain"></a>

### [Task reports and diagnostics](cli/reports.md)

Select fields, page through details and diagnose unresolved commits.

<a id="effective-coverage"></a><a id="pr-rework"></a><a id="work-item-breakdown"></a>

### [Coverage and breakdowns](cli/coverage.md)

Read exact values and lower bounds. Check rework and the distribution of usage.

<a id="repair-and-retry-evidence"></a><a id="comparing-work-items"></a>

### [Repair links and comparisons](cli/compare.md)

Verify the evidence for a repair or retry before comparing work items.

<a id="run-details-within-a-work-item"></a><a id="work-items"></a>

### [Run details and work items](cli/details.md)

Filter one task’s Runs and interpret its work item reference.

## Handle failures

<a id="5-exit-code-contract"></a><a id="json-streams-and-failures"></a>

### [Exit codes and JSON errors](cli/diagnostics.md)

Read both streams and check what the command completed before deciding whether to retry.
