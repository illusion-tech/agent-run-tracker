# Agent Run Tracker (ART)

**English** · [简体中文](README.zh-CN.md)

ART is a command-line tool for tracking the work behind a GitHub issue
or pull request. It connects local agent logs to commits and shows which
requests, tokens, tool calls and costs the records can account for.

[Install](#install) · [Try a real report](#try-it) · [Record your first Run](#use-it-in-your-project) · [T3 Code](#follow-one-task-across-engines-in-t3) · [Supported tools](#supported-tools) · [Upgrade](docs/compatibility.md#upgrades-move-forward)

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/en/overview-light.svg">
  <img src="docs/images/en/overview-light.svg" alt="ART combines the logs of two Claude Code runs, 8 Git commits and issue #135 into a work item report: at least 109 million tokens, an estimated cost of at least 35.47 USD, 6 rework rounds, and gaps in the logs.">
</picture>
</p>

## Install

ART officially supports Linux and Windows. You can try building from source
on macOS. ART provides no prebuilt binaries, routine CI checks or
compatibility guarantees for that platform.

**Download a binary.** The [v0.13.0 release][release] has executables for
Windows (`x86_64`) and Linux (`x86_64` and `aarch64`, glibc 2.35 or later).
Extract one into a directory on your `PATH`. The release notes show how to
verify the download.

**Install the same binary with cargo-binstall:**

```sh
cargo binstall --strategies crate-meta-data agent-run-tracker@0.13.0
```

**Build from source.** You need Rust 1.100.0 or later, a C compiler and a linker.

```sh
cargo install agent-run-tracker --version 0.13.0 --locked
```

ART is ready when `art --version` prints a line that starts with `art 0.13.0`.

## Try it

Reproduce the report for [ART issue #135][issue135] from a public
[snapshot][runs]. The command reads the downloaded records offline and
leaves your own sessions untouched.

```sh
git clone https://github.com/illusion-tech/laneflow-agent-runs.git
git -C laneflow-agent-runs switch --detach 3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222
art --lang en --repo agent-run-tracker --data-repo laneflow-agent-runs report task 'gh:illusion-tech/agent-run-tracker#135'
```

Use `art 0.13.0` and the commit above to reproduce the numbers. If your
Git cannot clone a SHA-256 repository, download the [same snapshot as a ZIP][snapshot]
and pass the extracted directory to `--data-repo`.

### Read the result

- Two Claude Code Runs covered research and implementation. All **eight
  commits** came from the implementation Run. The PR went through six
  rounds of rework.
- ART observed **109,375,334 tokens**, about 99% from cache reads. Public
  API rates put that usage at **USD 35.47**. Gaps in both logs leave the
  full totals unknown.
- All **426 tool attempts** have results. The outcomes of the **429
  observed requests** remain unknown. The report groups all 855 records
  under `Unknown agent` because they lack verified executor identities.

<p align="center">
<img src="docs/images/en/report.svg" alt="ART report in a terminal: issue #135 has two Runs, both succeeded with gaps in their records. The token total is unknown; 108,959,823 input and 415,511 output tokens were observed, with an estimated cost of 35.4727098 USD and 6 rework rounds.">
</p>

<details>
<summary>Complete report as text</summary>

```text
ART  /  TASK  gh:illusion-tech/agent-run-tracker#135   [UNCERTAIN]
Coverage        0 / 2 runs complete  ·  0 failed or cancelled
Tokens          unknown total
Observed        108,959,823 input tokens  ·  415,511 output tokens
Metrics         Requests lower bound  ·  Tokens lower bound  ·  Cost lower bound  ·  Observed coverage for tool results 426/426, latency 404/429, model 429/429
Member work     gh:illusion-tech/agent-run-tracker#135  ·  ≥109,375,334 tokens  ·  0 shared  ·  0 pending allocation  ·  0 unassigned  ·  Tool attempts 426
Member gaps     Pending allocation 0  ·  Unknown agent 855  ·  Outside member scope 0

RUNS ──────── 2/2 shown   ·   warnings 2/2 shown
! run_01ma8vcbf2rcxby4d6x7cas3mv  research        succeeded / partial
  └─ missing_response_records,transcript_unrecorded_calls
! run_01ma8wnnyc9xk96zgys4ssmnyf  implementation  succeeded / partial
  └─ missing_response_records,missing_response,transcript_unrecorded_calls

ACTIVITY ──────── 1 run without commits
Requests        429 observed  ·  unknown total  ·  per-request latency unknown
Records         429 single-request  ·  0 snapshots  ·  0 turn records  ·  0 run-level
Estimated cost  unknown USD total  ·  35.4727098 USD observed
Cost basis      pricelist_recomputed  ·  2026-12-30
Pricelist       anthropic/claude-opus-5-5 @ 2026-12-03 (standard_5m_cache)  ·  checked 2026-12-30  ·  registry 0.13.0
Pricing gaps    incomplete_usage
Model           anthropic/claude-opus-5-5[xhigh]  ·  411 records
Model           anthropic/claude-opus-5-5[high]  ·  18 records
Tools           426 calls  ·  426 attempts  ·  1,704,018 ms cumulative
                1,699,798 ms active union
Request results No confirmed results  ·  0 pending  ·  429 unknown  ·  0 conflicting
PR rework       0 zero rounds  ·  1 reworked  ·  0 unknown  ·  6 observed rounds
```

</details>

To investigate the same work item, keep the dataset and task ID in the
example and change the query.

| Question | Query |
| --- | --- |
| Which Runs have incomplete coverage? | [`report runs`](docs/cli/details.md#run-details-within-a-work-item) with `--incomplete` after the ID |
| Where did the tokens and cost go? | [`report breakdown`](docs/cli/coverage.md#work-item-breakdown) by role, model, harness, runtime or agent |
| Who performed each request or tool call? | [`report task`](docs/cli/members.md#member-attribution-and-corrections) with `--members` after the ID |

For scripts, use `art --json`, check the [exit code][exit] and inspect
[`metric_coverage`](docs/cli/coverage.md#effective-coverage). A successful
query can return `null` for an unknown total. Use `--compact` for a short
[report][reports]. You can also [compare similar work items](docs/cli/compare.md#comparing-work-items).

To inspect the installed CLI offline, run
[`art --json describe run end`](docs/cli/preflight.md#offline-command-description)
or supply another command path. If a write fails, check the
[diagnostic](docs/cli/diagnostics.md#json-streams-and-failures) on stderr for
completed steps and retry guidance.

## Use it in your project

A **Run** records one executor's work. Several Runs can contribute to the
same **work item**, a GitHub issue or pull request. Keep the records in a
**data repository** outside your project. A directory is enough for local
use. Use Git to share the records with your team.

The example uses Claude Code CLI with `example/widget`. For other tools,
including [T3 Code Desktop](#follow-one-task-across-engines-in-t3), choose
the [matching source](#supported-tools) before you start.

### Set up the data repository (once)

Create a directory, and in it a file `data/v1/datasets.json` that says which
GitHub repository the `widget` records belong to:

```json
{
  "schema_version": 1,
  "datasets": {
    "widget": { "work_items": "gh:example/widget" }
  }
}
```

### Record a Run

Set the approved data directory in a POSIX shell in the project worktree. The helper keeps your defaults unchanged. Use the same shell throughout.

```sh
data=/path/to/agent-runs
task='gh:example/widget#42'
widget_art() { art --json --data-repo "$data" --repo widget "$@"; }
widget_art preflight --task "$task" --harness anthropic/claude-code/cli
```

**Start only with authorization and `decision: start`.** Verify the dataset, work item, release pin and reader. Exit 0 can also mean `stop`. For other decisions, [check the worktree][recovery].

```sh
widget_art run start --task "$task" --harness anthropic/claude-code/cli
```

Save `run_id` and `year_month` from the receipt. Open a fresh Claude Code session for this task. Verify and link each commit as you make it. Skip the last line if there is no commit.

```sh
run='REPLACE_WITH_RUN_ID'
month='REPLACE_WITH_YEAR_MONTH'
widget_art run link-commit --expect-run "$run" --oid "$(git rev-parse HEAD)"
```

**Preview the transcript.** After the session closes, confirm permission to read the matching file under `~/.claude/projects/`. Use `--finalize` only once the file will no longer grow.

```sh
log=/path/to/session.jsonl
widget_art ingest inspect claude-code --file "$log" --finalize --run "$run" --year-month "$month"
```

Verify the source, range, model and counts. Require an empty `redaction_violations` list. After import approval, confirm with this preview's `selection`. Preview again if the evidence changes.

```sh
selection='REPLACE_WITH_SELECTION'
widget_art ingest claude-code --file "$log" --finalize --expect-run "$run" --year-month "$month" --expect-selection "$selection"
widget_art run readiness --run "$run" --year-month "$month"
```

**End and report.** Check `can_end` and `suggested_declaration`. Even
with no requests pending, a transcript can lack proof of full coverage.
If work succeeded and the only gap is `transcript_unrecorded_calls`,
record the known lower bound.

```sh
widget_art run end --expect-run "$run" --status succeeded --require-ready \
  --completeness partial --gap-reason transcript_unrecorded_calls
```

If `can_declare_complete` is true and you verified all the work, omit
the continuation and both options on the second line. For any other gap,
[check the cause](#if-the-run-has-gaps). Keep the original Run ID on retries.

```sh
widget_art report task "$task" --fields total_runs,total_tokens,metric_coverage.total_tokens
```

When `total_tokens` is `null`, check `metric_coverage.total_tokens`.
A `lower_bound` value counts the tokens ART could verify.

### If the Run has gaps

| Situation | Next step |
| --- | --- |
| Subagents, compaction or several tasks in one session | [Import each relevant file and limit its range][claude]. |
| Requests or tools are pending | Reimport the same range after results arrive. To close a Claude transcript Run early, use the actual status and `--completeness partial`. Use `--gap-reason pending_tool_result` only for confirmed ranges with just tools pending. Missing responses require `missing_response_records`. |
| No usage and nothing pending | Use `--completeness partial --gap-reason missing_usage`. See [other end conditions][finish]. |
| A report says `partial` | Check `art report doctor`. A missing tool outcome can leave the token count exact. |
| A previous Run is still active | Follow [recovery][recovery] or [hand over the worktree](docs/cli/runs.md#hand-off-a-worktree) once the executor releases control. |

An authorized agent can follow the [portable Skill][skill] for these steps.

## Supported tools

| Tool | Log | Import command |
| --- | --- | --- |
| T3 Code Desktop | Task timeline and authorized native logs from Codex, Claude Code or Antigravity | [`art ingest t3`](docs/cli/t3.md#collect-a-t3-task-across-engines) |
| Claude Code | Session transcript | [`art ingest claude-code`](docs/sources/claude_code_transcript.md) |
| Claude Code | OpenTelemetry logs, instead of the transcript | [`art ingest claude-code-otel`](docs/sources/claude_code_otlp.md) |
| Claude Code in the cloud, such as a Claude project thread | Session events, read in the session | [`art ingest claude-code-events`](docs/sources/claude_code_session_events.md) |
| Codex CLI | Event log or [verified process with native response detail](docs/cli/meter.md#verified-codex-process-metering) | [`art ingest codex`](docs/sources/codex_cli_jsonl.md) |
| Codex Desktop | Session log | [`art ingest codex`](docs/sources/codex_desktop_jsonl.md) |
| GitHub Copilot CLI and App | OpenTelemetry file, enabled before the session starts | [`art ingest copilot-otel`](docs/sources/copilot_otel.md) |
| Antigravity | Local transcript | [`art ingest antigravity`](docs/sources/antigravity_transcript.md) |
| MiniMax Code | Session log | [`art ingest mcode`](docs/sources/minimax_code_session_jsonl.md) |
| ZCode | Session database | [`art ingest zcode`](docs/sources/zcode_session_store.md) |
| OpenCode | Session database | [`art ingest opencode`](docs/sources/opencode_session_store.md) |

For Copilot, you can [cross-check the session journal](docs/sources/copilot_session_journal.md)
against the imported OpenTelemetry records. This check adds no usage.

Check the linked guide for supported versions, paths and selection
options. Find the identifier for `--harness` with a lookup.

```sh
art registry lookup --harness "Codex"
```

### Follow one task across engines in T3

Codex → Claude Code → Codex means three Runs on one work item.
Start a Run when the engine, provider instance or native session changes.
A model switch within one continuous session can stay in the same Run.

1. Check the [host and runtime](docs/adapters.md#hosting-a-native-engine)
   with `art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex`.
2. [Plan the segments](docs/cli/t3.md#plan-from-host-pages) with
   `art ingest t3 --pages --plan`. Check gaps and required Runs before
   importing any authorized native evidence.
3. For a long task, [save checkpoints](docs/cli/checkpoints.md#resume-a-checkpointed-collection)
   while launch headers are available. Use `art run checkpoints` to
   find the unfinished tail. Late results belong to the original Run.

## Data and privacy

- **Raw logs stay local.** ART writes only selected, redacted records to the data
  repository. It stores no prompts, replies or tool arguments.
- **Records are plain files.** Runs are JSONL that you can read and review.
  SQLite is only an index, and ART can rebuild it at any time.
- **You decide what to publish.** Importing and reporting upload nothing. Only
  [`art publish`][publish] pushes records to a remote.
- **Get permission first.** Installing ART or the Skill does not authorize anyone
  to collect or publish logs. Before you share records, review them and run
  `art validate`.

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en/data-flow-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/en/data-flow-light.svg">
  <img src="docs/images/en/data-flow-light.svg" alt="Local logs, the selection and redaction by ART, the JSONL run records and the local report all stay on your computer. ART keeps token counts, models, tool names, times and statuses, and stores no prompts, replies, tool arguments or local paths. Records reach the shared data repository only when you run art publish.">
</picture>
</p>

The [LaneFlow telemetry contract][contract] defines the event schema and the
redaction rules.

## Documentation and help

[Browse by task](docs/README.md) · [Agent workflow](skills/agent-run-tracker/SKILL.md) · [Contribute](AGENTS.md)

| Goal | Guide |
| --- | --- |
| Install or upgrade | [Build from a reviewed commit][build] · [Release notes][releases] · [Compatibility and upgrades](docs/compatibility.md) |
| Configure the CLI | [Commands][cli] · [Settings][config] · [Language][language] (`--lang zh-CN` or `ART_LANG=zh-CN`) |
| Connect a tool | [Adapter guide](docs/adapters.md) · [Harness, runtime and model IDs](docs/registry.md) |
| Verify a result | [Independent evidence](docs/cli/evidence.md#independent-request-evidence) · [Delivery and review](docs/cli/members.md#work-results-and-handoffs) · [Architecture and commit mapping](docs/architecture.md) |

[Open an issue][issues] with a minimal example. Leave out private logs and credentials.

## License

[Apache License 2.0](LICENSE)

[issue135]: https://github.com/illusion-tech/agent-run-tracker/issues/135
[runs]: https://github.com/illusion-tech/laneflow-agent-runs
[snapshot]: https://github.com/illusion-tech/laneflow-agent-runs/archive/3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222.zip
[finish]: skills/agent-run-tracker/references/ingestion.md#finish-once
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.13.0
[releases]: https://github.com/illusion-tech/agent-run-tracker/releases
[claude]: skills/agent-run-tracker/references/sources/claude_code_transcript.md
[recovery]: docs/cli/worktrees.md#startup-and-failure-recovery
[skill]: skills/agent-run-tracker/references/installation.md
[publish]: docs/cli/publish.md#publication-art-publish
[contract]: https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md
[exit]: docs/cli/diagnostics.md#5-exit-code-contract
[reports]: docs/cli/reports.md#reporting--diagnostics-art-report
[language]: docs/cli/configuration.md#display-language
[cli]: docs/cli-design.md#4-command-tree
[config]: docs/cli/configuration.md#2-global-options--configuration-precedence
[build]: skills/agent-run-tracker/SKILL.md#check-or-install-the-cli
[issues]: https://github.com/illusion-tech/agent-run-tracker/issues
