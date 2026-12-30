---
name: agent-run-tracker
description: Use art to check harness, runtime and model IDs offline, inspect an approved log, track work across T3 engines or diagnose a report. Record only when the user or an authorized repository policy requests tracking.
---

# Agent Run Tracker

Installing this Skill grants no permission to record or publish. Consent,
commit conventions and the creation of external issues stay with the project.
If tracking is declined, skip it. If the authorization or the destination is
unclear, pause tracking and continue the underlying task.

| Task | Where to go |
| --- | --- |
| Install this Skill | [Install the Agent Skill](references/installation.md) |
| Look up or check a harness, runtime or model ID | [Check identity offline](#check-identity-offline), then stop |
| Check a destination or take over work | [Check the workflow](#check-the-workflow) |
| See details for an authorized pointer | `art --json run status` |
| Inspect a command offline | `art --json describe run end` or supply another command path |
| Read a report | [Read a report](#read-a-report); no Run is needed |
| Track a Run | [Discover a source](#discover-a-source-before-recording) and [start or resume](#start-or-resume) |
| Resume a long collection across sessions | [Check local progress](references/ingestion.md#resume-a-long-collection) before requesting any log access |
| Track a T3 task | [Check the host and engine](#check-identity-offline), then [select the timeline](references/ingestion.md#collect-a-t3-task-across-engines) |
| No issue or PR resulted | [Release an unlinked Run locally](references/reconciliation.md#release-an-unlinked-run-locally) |
| Change executor or recover missed work | [Handoff and backfill](references/ingestion.md#transfer-control-or-register-missed-work) |
| Publish records | [Publish authorized records](references/reconciliation.md#publish-authorized-records) |

For a person who asks for a language, add `--lang zh-CN` or `--lang en`.
`--lang auto` ignores `ART_LANG` and follows the system for one invocation. In
automation, rely on option names, diagnostic codes and JSON fields: the
display language changes neither Compact nor JSON output, including strings
such as `preview`, `guidance`, `refine` and error messages.

Use `art --json describe` to discover commands without opening a repository,
logs or credentials. For `schema_version: 1`, follow `subcommands` and check
the leaf's arguments, groups, constraints, result, streams and effects.
Place a global option at or below its `scope` path. Use `--minify` only
once per report. Check the constraints for the selected adapter and mode,
including `forbidden_values` in comma-separated gap reasons. For a T3 proof
match the adapter and runtime in `ingest capabilities`. Use `ingest t3` for
Claude Code under T3. Combine common
result fields with every matching variant. Honor `selected_by` for a
projected task report and treat omitted evidence as unknown.
Read both streams and the exit status. On failure, use the final stderr
diagnostic and [check the retry guidance](references/reconciliation.md#handle-errors-locally)
before doing more work. A description never authorizes a write.

Check `effects.network` and `effects.writes` before executing a command.
In partial clones, `sync pr`, `validate --base`, `run start`,
`run link-commit --oid` and `report doctor` may fetch and store missing Git
objects. Plain `validate` (`without_base`) and the default HEAD lookup in
`run link-commit` (`without_oid`) stay offline. Without a configured cache
(`without_db`), `report doctor` can still fetch the release pin. If remote
access is prohibited, do not assume a local ref guarantees an offline read.

## Read a report

First [check the destination and the cache path](references/reconciliation.md#check-the-data-and-reports).
Choose the narrowest query that answers the question:

| Question | Command |
| --- | --- |
| Run count, token bounds and gaps | [Select task fields](references/reconciliation.md#select-task-fields) when `report task --help` lists `--fields` |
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

Use the CLI and Skill from the same release or reviewed revision. T3 Code
Desktop requires ART 0.12.0 or later. Use 0.12.1 or later to collect
a verified Codex turn after an earlier disconnect in the same session.
Check the advertised capabilities before collecting a task. With another
version, check the command's `--help` for each option you need. Never
start a Run to test an ID.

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
cargo binstall --strategies crate-meta-data agent-run-tracker@0.13.0
```

ART officially supports Linux and Windows. Releases include binaries for
Linux (`x86_64` and `aarch64`, glibc 2.35 or later) and Windows (`x86_64`).
The command installs only the attached executable. It fails on other targets
or before the release is public. Without `--strategies`, it may build from
source instead. It checks no attestation, so verify the installed file
against the pinned commit `$commit`.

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

On macOS, you can try a source build with the user's permission. ART
provides no prebuilt binaries, routine CI checks or compatibility
guarantees for that platform.

From crates.io:

```sh
cargo install agent-run-tracker --version 0.13.0 --locked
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

Identify the surface where the user works, the engine executing the
request and the model separately. The CLI needs no configuration,
worktree, data repository, network or session files for these checks.

```sh
art --json registry lookup --harness "T3 Code" --runtime Codex
art --json registry check --harness t3tools/t3code/desktop --runtime openai/codex
art --json registry check --model openai/gpt-6.3-astra
```

Replace the examples with identities supported by evidence from this
session. Use any one flag or a combination.

1. Read `match` and `candidates`. Narrow the query if `refine` is present.
   Verify each candidate, even when there is only one. A model family
   or entry point cannot establish a specific model.
2. Require exit `0` and `valid: true` for every declared ID. Exit `2`
   reports a validation error on stderr. Exit `1` signals a runtime error.
   Compare `registry_version` with the project's pin. Recheck actual
   identities at commit time if the session switched models.
3. Stop here for identity-only work. Registration alone proves neither
   execution nor permission to read a log.

## Discover a source before recording

Query the actual entry point. For a T3 session, also supply its verified
runtime. The examples show two independent queries.

```sh
art --json ingest capabilities --harness minimax/minimax-code/desktop
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex
```

These queries read no logs. Check `supported` and the matching entry in
`sources`. An empty list means there is no reader for that combination.
Respect `inspect_only`. Report a gap if the installed CLI or pinned reader
lacks a capability. Never record a hosted session as a direct launch.

For multi-agent work, [check each workflow](references/ingestion.md#check-a-workflow-offline)
on that source. Look for `workflow_schema_version: 1` before using
`--workflow` or `--native-version`. Treat a missing declaration as
`undeclared`. Never infer workflow support from `supported: true`.
The query leaves `input_checked: false` and grants no access.

| Work to collect | Procedure |
| --- | --- |
| A T3 task, including Claude Code or a change of engine | Check `timeline.pages.schema_version = 1` and [plan from pages](references/ingestion.md#collect-a-t3-task-across-engines) with `ingest t3 --pages --plan`. [Collect in batches](references/ingestion.md#long-t3-threads) while launch records remain available. |
| A single T3 Codex turn | Check page support and `guarded_import.turn_evidence`, then [match a completed item](references/ingestion.md#collect-a-t3-codex-turn) in a one-turn interval. Revisit a running prefix after the turn ends. |
| A verified Codex or Antigravity launch in T3 | Check `guarded_import` and use [the matching launch version](references/ingestion.md#other-hosted-launches). |
| A direct Codex CLI process with independent launch evidence | Check `process_meter` and [select the primary source](references/sources/codex_cli_jsonl.md#verified-process-metering) before importing either log. |
| Another direct import | [Choose a reader](references/ingestion.md#choose-a-reader) and save the starting boundary. [Locate the session](references/locating.md) only when `locate.supported` is true and reading the candidate files is authorized. |

Get permission before reading private logs. Check the source, session
and bounds before a write. Starting, importing and publishing each
require authorization. For a reviewed direct import, [bind the preview to
its Run](references/ingestion.md#inspect-before-writing) and confirm with
`--expect-selection`. For each changed publication, [review the full
candidate](references/reconciliation.md#preview-the-publication) and confirm
with `--expect-scope`. Check the pinned CLI for these options first.

For gaps or disputed results, use [independent evidence](references/ingestion.md#independent-evidence).
Keep configured, requested and provider-reported models separate.
Never construct a complete inventory from the log under review.
A `nonterminal_poll` means the wait returned while the cell was running.
Follow [the end rules](references/ingestion.md#finish-once) for pending,
unknown or disputed attempts.

Review [member assignments](references/ingestion.md#fixed-members)
before attributing work to an agent. Check [delivery, adoption and
independent review](references/ingestion.md#work-results) separately.
Preview all affected files and endpoints before sharing any correction.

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
- For `draft_pending`, stop and [check the local confirmation](references/reconciliation.md#release-an-unlinked-run-locally).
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
  With `review_cleanup`, [verify the end](references/reconciliation.md#clear-a-pointer-after-end).
  With `review_deferred`, verify the original owner and authorized source
  before finalizing. Check `deferred.matches` even alongside a newer Run.
  Keep each original ID and month separate.

On an older build without `preflight` (check `art --json describe preflight`),
verify the local pointer's destination before using `run status`. Verify
the declaration, pin, readers and deferred work separately. If you cannot
verify ownership, stop tracking and continue the underlying work.

## Start or resume

Set the quoted variables in each command to verified values.

| Variable | Value |
| --- | --- |
| `$harness` | The exact checked entry point. |
| `$version` | Use `--harness-version` only for a verified entry version. Omit unknown versions. |
| `$runtime` | For a hosted root, supply the verified engine via `--runtime`. Use `--runtime-version` for a known `identity.runtime_version`. |
| `$role` | `implementation`, `review`, `research`, `verification` or `triage`. |
| `$task` | A work item: a GitHub issue, or a pull request without one, written `gh:<owner>/<repo>#<number>`. |

A work item must belong to the repository that the data repository declares for
`$repo` in `data/v1/datasets.json`. ART refuses any other and never edits the
declaration. Without a declaration, it writes nothing to `$repo`, not even a
Run started without a work item: ask the maintainers of the data repository to
add it. Pass `--task` once for each work item known at the start. Work items
done together in one Run, such as a batch of small issues, all link to that
Run.

1. [Check the workflow](#check-the-workflow). Start only in a verified idle
   worktree. Resume an existing Run only when its ID, work items (`task_ids`),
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
4. Start once, then verify the ID and destination against the active
   Run. Save `$run` and `$month` from the start receipt before the second
   command. Supply the same known runtime to both commands. For T3, set
   `$harness` to `t3tools/t3code/desktop`. Omit both runtime flags for an
   unknown direct engine.
   Keep the task ID across switches. If a previous executor still owns
   the pointer, follow [handoff](references/ingestion.md#transfer-control-or-register-missed-work).

```sh
art --repo "$repo" --data-repo "$data" --json run start --task "$task" --role "$role" --harness "$harness" --runtime "$runtime"
art --repo "$repo" --data-repo "$data" --json preflight --task "$task" --harness "$harness" --runtime "$runtime" --expect-run "$run" --year-month "$month"
```

Keep `run_id`, `year_month`, the work item IDs and `started_at_ms` locally for
[recovery](references/reconciliation.md#recover-a-saved-run). A Run ID is
`run_` plus 26 lowercase Crockford Base32 digits: the first is `0` to `7`, and
none is `i`, `l`, `o` or `u`. If the pointer is missing or differs after the
start, stop and reconcile the returned record before you retry.

## Record and verify

Set `$run` and `$month` from the start receipt. Check the exact write
command's `--help` for `--expect-run`. Where available, pass it on every
write that uses the active pointer, including the first attempt. The ID
check and write share the worktree lock. Never combine it with `--run`.
Neither `preflight` nor `run status` reserves the worktree.

If the option is missing (including ART 0.12.1), use the original
`--repo "$repo" --data-repo "$data"` with `--run "$run" --year-month "$month"`
where supported. An explicit end needs [separate pointer cleanup](references/reconciliation.md#clear-a-pointer-after-end).
For a pointer-only operation such as `defer`, retain exclusive control or
upgrade. [Reconcile a lost receipt](references/reconciliation.md#recover-a-lost-receipt)
before retrying. Keep the saved ID even if another Run has started.

- **Work items.** Link each work item that joins later with
  `art --json run link-task --expect-run "$run" --task "$task"` before the end.
  Links are only added. Repeating one changes nothing. `art run end` refuses
  a Run without a work item, and an ended Run takes no new one.
  If the work produced no issue or PR, [review a local disposition](references/reconciliation.md#release-an-unlinked-run-locally).
  Keep the private receipt, original JSONL and worktree together.
- **Commits.** Recheck the active Run, then link each real commit by its
  verified original OID. In the original worktree use
  `art --json run link-commit --expect-run "$run" --oid "$oid"`.
  In a linked worktree use the explicit Run and month instead. While the
  Run is active in either worktree, ART expands an abbreviation and returns
  the full OID as `original_oid`. In another clone, in a fork or after the
  end, pass the full OID. Add
  `--role contributing` for a supporting Run. Use the returned `Agent-Run:`
  trailer only where project policy permits it.
- **Usage and end.** [Inspect, import and end the Run](references/ingestion.md),
  including failed or cancelled attempts. Never end a Run without its matching
  active pointer. Where `art run readiness` exists, run it before the end and
  pass `--require-ready` to `run end`. Inspect [per-metric coverage](references/reconciliation.md#read-full-results)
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
