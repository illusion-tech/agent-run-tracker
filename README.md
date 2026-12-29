# Agent Run Tracker (ART)

**English** · [简体中文](README.zh-CN.md)

One issue. An AI coding agent researched it, implemented it, then reworked the
pull request through six rounds of review. How many tokens did that take? Which
run produced the commits? And how much of this can you verify?

ART is a command-line tool that answers these questions from the agent's local
logs. It links every run to its Git commits and to the issue or pull request it
worked on. When a log is missing something, the report says so instead of
filling the gap with an estimate.

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/en/overview-light.svg">
  <img src="docs/images/en/overview-light.svg" alt="ART combines the logs of two Claude Code runs, 8 Git commits and issue #135 into a work item report: at least 109 million tokens, an estimated cost of at least 35.47 USD, 6 rework rounds, and gaps in the logs.">
</picture>
</p>

We track the development of ART with ART. This is the real report for
[#135][issue135], the issue that added a way to finish a Run after its session
has ended. The picture leaves out 5 lines, such as the price source; the text
version below it is complete.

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

RUNS ──────── 2/2 shown   ·   warnings 2/2 shown
! run_01ma8vcbf2rcxby4d6x7cas3mv  research        succeeded / partial
  └─ missing_response_records,transcript_unrecorded_calls
! run_01ma8wnnyc9xk96zgys4ssmnyf  implementation  succeeded / partial
  └─ missing_response_records,missing_response,transcript_unrecorded_calls

ACTIVITY ──────── 1 run without commits
Requests        unknown total  ·  per-request latency unknown
Records         429 single-request  ·  0 snapshots  ·  0 turn records  ·  0 run-level
Estimated cost  unknown USD total  ·  35.4727098 USD observed
Cost basis      pricelist_recomputed  ·  2026-12-23
Pricelist       anthropic/claude-opus-5-5 @ 2026-12-03 (standard_5m_cache)  ·  checked 2026-12-23  ·  registry 0.11.0
Pricing gaps    incomplete_usage
Model           anthropic/claude-opus-5-5[xhigh]  ·  411 records
Model           anthropic/claude-opus-5-5[high]  ·  18 records
Tools           426 calls  ·  426 attempts  ·  1,704,018 ms cumulative
                1,699,798 ms active union
PR rework       0 zero rounds  ·  1 reworked  ·  0 unknown  ·  6 observed rounds
```

</details>

What it tells you:

- **Who did what.** One research run made no commits. One implementation run
  made 8, and its pull request went through 6 rounds of rework.
- **What it used.** At least 109 million tokens, about 99% of them cache reads.
  At public API prices that is at least 35.47 USD, which is an estimate and not
  an actual bill.
- **How far to trust it.** The logs of both runs have gaps, so the total is
  "unknown" and the report gives only the lower bound it can verify. The reasons
  are listed under each run.

ART supports [Claude Code, Codex, GitHub Copilot, Antigravity, MiniMax Code, ZCode and OpenCode](#supported-tools).
It checks records and does not judge code quality.

[Install](#install) · [Try it](#try-it) · [Use it in your project](#use-it-in-your-project) · [Supported tools](#supported-tools) · [Data and privacy](#data-and-privacy)

## Install

**Download a binary.** The [v0.11.0 release][release] has executables for
Windows (`x86_64`) and Linux (`x86_64` and `aarch64`, glibc 2.35 or later).
Extract one into a directory on your `PATH`. The release notes show how to
verify the download.

**Install the same binary with cargo-binstall:**

```sh
cargo binstall --strategies crate-meta-data agent-run-tracker@0.11.0
```

**Build from source, on macOS and other systems.** You need Rust 1.100.0 or
later, a C compiler and a linker:

```sh
cargo install agent-run-tracker --version 0.11.0 --locked
```

ART is ready when `art --version` prints a line that starts with `art 0.11.0`.

## Try it

You can generate the report above on your own computer. The records of ART's
development are public in the [laneflow-agent-runs][runs] data repository. Clone
it, switch to the commit that the report comes from, and run the query:

```sh
git clone https://github.com/illusion-tech/laneflow-agent-runs.git
git -C laneflow-agent-runs switch --detach 3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222
art --lang en --repo agent-run-tracker --data-repo laneflow-agent-runs report task 'gh:illusion-tech/agent-run-tracker#135'
```

This commit fixes the data and `art 0.11.0` fixes the price list, so your numbers
should match the report exactly. For the latest records, run
`git -C laneflow-agent-runs switch main`.

The repository uses the SHA-256 object format, which old versions of Git cannot
clone. You can download the [same commit as a ZIP][snapshot] instead and pass the
extracted directory, `laneflow-agent-runs-3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222`,
as `--data-repo`. Once you have the data, the report needs no network and reads
none of your logs.

Replace `report task` in the command to see more:

| Question | Query |
| --- | --- |
| How long did each Run take, and what did it commit and read from the cache? | [`report runs`](docs/cli-design.md#run-details-within-a-work-item), with `--incomplete` at the end |
| Where did the tokens and the cost go? | [`report breakdown`](docs/cli-design.md#work-item-breakdown), by role unless you add `--by model`, `--by harness` or `--by status` |

You can also [compare similar work items](docs/cli-design.md#comparing-work-items)
by what they used and whether they were accepted.

## Use it in your project

Three terms first:

- A **Run** records one executor's work. [Hand off a worktree](docs/cli-design.md#hand-off-a-worktree)
  after a confirmed release or [register missed work](docs/cli-design.md#register-missed-work)
  with a separate retrospective receipt.
- **Work item**: what the Run works on, a GitHub issue or pull request, written
  `gh:<owner>/<repo>#<number>`.
- **Data repository**: the directory that holds the records, outside your
  project. A plain directory is enough on one computer. Make it a Git repository
  to share it with your team.

The example uses the Claude Code CLI and a project named `example/widget`.
Replace the paths and names with your own.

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

ART never creates this file for you. Without it, `art run start` fails with
`dataset_undeclared`.

Then make the directory your default data repository. Use an absolute path. This
replaces any defaults you already have:

```sh
art init --data-repo /path/to/agent-runs --repo widget
```

### Record a Run

Run these commands in a Git worktree of your project. A worktree can have only
one active Run, so use a separate worktree for parallel work.

1. Start the Run, then open a **new** Claude Code session for the work:

   ```sh
   art run start --task 'gh:example/widget#42' --harness anthropic/claude-code/cli
   ```

2. After each commit, link it to the Run:

   ```sh
   art run link-commit
   ```

3. When the work is done and you have left the session, find its log, usually
   `~/.claude/projects/<project>/<session ID>.jsonl`. Preview it first, which
   writes nothing:

   ```sh
   art ingest inspect claude-code --file /path/to/session.jsonl --finalize
   ```

4. If the number of requests and the model look right, import it. `--finalize`
   says that the log will not grow any more, so never use it while the session
   is still open:

   ```sh
   art ingest claude-code --file /path/to/session.jsonl --finalize
   ```

5. When the import of every file shows 0 pending requests and 0 pending tools,
   end the Run and read the report:

   ```sh
   art run end --status succeeded
   art report task 'gh:example/widget#42'
   ```

Common cases:

- **The session used subagents or compacted its context.** Those logs are in
  separate files. [Import each one][claude].
- **One session did several tasks.** [Limit the time range][claude] of the
  import to leave out the other work.
- **The report says `partial`.** Check `art report doctor` and
  [`metric_coverage`](docs/cli-design.md#effective-coverage) in task JSON.
  A missing tool result can leave the measured token total exact.
- **Requests or tools are still pending.** Import the same ranges again once
  the log has the missing records. If you must close a Claude Code transcript
  Run, choose the actual work status and `--completeness partial`. Use
  `--gap-reason pending_tool_result` for confirmed ranges with only pending
  tools. Missing requests require `--gap-reason missing_response_records`.
- **You imported no log, or the log holds no usage.** If nothing is pending, end
  the Run with `--completeness partial --gap-reason missing_usage` instead of the
  default `complete`. For other cases, see [how to end a Run][finish].
- **A Run was left open.** See [startup and recovery][recovery].

With the [Agent Skill][skill], your coding agent can follow the same steps
itself.

## Supported tools

| Tool | Log | Import command |
| --- | --- | --- |
| Claude Code | Session transcript | [`art ingest claude-code`](docs/sources/claude_code_transcript.md) |
| Claude Code | OpenTelemetry logs, instead of the transcript | [`art ingest claude-code-otel`](docs/sources/claude_code_otlp.md) |
| Claude Code in the cloud, such as a Claude project thread | Session events, read in the session | [`art ingest claude-code-events`](docs/sources/claude_code_session_events.md) |
| Codex CLI | Event log or [verified process with native response detail](docs/cli-design.md#verified-codex-process-metering) | [`art ingest codex`](docs/sources/codex_cli_jsonl.md) |
| Codex Desktop | Session log | [`art ingest codex`](docs/sources/codex_desktop_jsonl.md) |
| GitHub Copilot CLI and App | OpenTelemetry file, enabled before the session starts | [`art ingest copilot-otel`](docs/sources/copilot_otel.md) |
| Antigravity | Local transcript | [`art ingest antigravity`](docs/sources/antigravity_transcript.md) |
| MiniMax Code | Session log | [`art ingest mcode`](docs/sources/minimax_code_session_jsonl.md) |
| ZCode | Session database | [`art ingest zcode`](docs/sources/zcode_session_store.md) |
| OpenCode | Session database | [`art ingest opencode`](docs/sources/opencode_session_store.md) |

Supported versions, log locations and range options differ, so read the page of
your tool before you import. To find the identifier for `--harness`:

```sh
art registry lookup --harness "Codex"
```

Development builds with `registry check --runtime` can also record a
root engine declaration and preview a T3 Code Desktop session. Check
[the host and source combination](docs/cli-design.md#log-ingestion-art-ingest)
before reading a file. With Codex 0.180.0, a matching T3 activity item can
[select one root turn](docs/cli-design.md#select-a-codex-turn-from-t3).
Preview the observed token counts, collect a running turn through a
completed item and import the remainder once the turn ends. See
[guarded T3 imports](docs/cli-design.md#guarded-t3-imports) for other
launch records. Antigravity version 2 evidence also covers pending tools.
When you [switch engines in T3](docs/cli-design.md#collect-a-t3-task-across-engines),
use `ingest t3` to collect Codex, Claude Code and Antigravity segments
under one task. Start a new ART Run when the engine, provider instance
or native session changes. Keep a verified session when only the model or
the phase changes. Once control is released, the agent can preview and
confirm `run handoff` while the old log is still being written. Keep late
results with the original Run. For missed work, register the historical
interval with `run backfill` before importing usage separately.
ART can match Antigravity steps automatically
from an authorized full transcript and ACP server log. Interrupted Codex
turns retain observed usage. Missing turns keep the total unknown.
The agent can [collect in batches](skills/agent-run-tracker/references/ingestion.md#long-t3-threads)
before older launches leave the host window. No background service runs.
Compare the work with `report breakdown --by runtime` or `--by agent`.
If an independent upstream inventory or an OpenAI response receipt is
available, [preview the evidence](docs/cli-design.md#independent-request-evidence)
to check whether any requests are still missing and which model the provider
reported. The receipt can fill missing usage without counting another call.
Use `report task` to check [request outcomes and retries](docs/cli-design.md#request-outcomes-and-retries).
The success rate covers confirmed results only. The report flags incomplete
coverage and counts unresolved attempts separately.
Use `report task TASK_ID --members` to distinguish the storing Run from
the executor. [Review and correct individual assignments](docs/cli-design.md#member-attribution-and-corrections)
without copying requests. [Follow an output through a handoff](docs/cli-design.md#work-results-and-handoffs)
to see who delivered it, whether it was adopted and who reviewed it.
Compare provider-based estimates separately from configuration scenarios.
Check the whole publication scope before sharing.
Version 0.11.0 lacks this entry surface.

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

## More

- **Scripts and CI**: use `art --json` for the complete result, and check the
  [exit code][exit]. A successful command can still return `null` for unknown
  usage, so read [`coverage_warnings`][reports] before you interpret totals.
- **For agents**: add `--compact` to a report command for a shorter summary.
- **Display language**: ART follows your system. Choose another
  [language][language] with `--lang zh-CN` or `ART_LANG=zh-CN`.
- **Upgrades**: data only migrates forward. Read the [release notes][releases]
  and the [compatibility policy](docs/compatibility.md) first.

## Documentation and help

- [CLI reference][cli] · [Configuration][config] · [Adapter guide](docs/adapters.md)
- [Architecture and commit mapping](docs/architecture.md) · [Tool and model IDs](docs/registry.md)
- [Build from a reviewed commit][build]

If something goes wrong, [open an issue][issues]. Keep private logs and
credentials out of it.

## License

[Apache License 2.0](LICENSE)

[issue135]: https://github.com/illusion-tech/agent-run-tracker/issues/135
[runs]: https://github.com/illusion-tech/laneflow-agent-runs
[snapshot]: https://github.com/illusion-tech/laneflow-agent-runs/archive/3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222.zip
[finish]: skills/agent-run-tracker/references/ingestion.md#finish-once
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.11.0
[releases]: https://github.com/illusion-tech/agent-run-tracker/releases
[claude]: skills/agent-run-tracker/references/sources/claude_code_transcript.md
[recovery]: docs/cli-design.md#startup-and-failure-recovery
[skill]: skills/agent-run-tracker/references/installation.md
[publish]: docs/cli-design.md#publication-art-publish
[contract]: https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md
[exit]: docs/cli-design.md#5-exit-code-contract
[reports]: docs/cli-design.md#reporting--diagnostics-art-report
[language]: docs/cli-design.md#display-language
[cli]: docs/cli-design.md#4-command-tree
[config]: docs/cli-design.md#2-global-options--configuration-precedence
[build]: skills/agent-run-tracker/SKILL.md#check-or-install-the-cli
[issues]: https://github.com/illusion-tech/agent-run-tracker/issues
