# Agent Run Tracker (ART)

**English** · [简体中文](README.zh-CN.md)

ART links AI coding agent runs to Git commits and work items. See which
runs contributed to a change, which models and tool calls the logs recorded,
and how much usage you can verify.

ART leaves missing usage unknown and never scores code quality.

[Read a report](#read-a-report) · [Try the sample](#try-the-sample) · [Connect a project](#connect-a-project) · [Scripts and CI](#scripts-and-ci)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/en/overview-light.svg">
  <img src="docs/images/en/overview-light.svg" alt="ART links agent logs and a Git commit to issue 42. The report shows one run with complete coverage and one with partial coverage.">
</picture>

## Read a report

**Both runs succeeded. Why is the token total unknown?** In this
[synthetic example][sample], the implementation run links one commit to
`gh:example/widget#42`. The review run is missing response records.
Only one of the two runs has complete coverage.

Here is an excerpt from `art 0.6.0` running `report task` on that work item.

```text
Tokens   : input=n/a (observed=1200, cache_read=n/a, cache_write=n/a)
           output=n/a (observed=300, reasoning=n/a)  total=n/a
Warnings :
  - run `run_01m9t077rddcfmcdtb0rk6btyv`: missing_response_records
Effort   : openai/gpt-5.4[high]=1
Tools    : calls=1 (attempts=1)  cumulative=1.2s  active_union=1.2s
```

ART observed at least 1,200 input tokens and 300 output tokens. The full
total is unknown (`n/a`). The 50% figure measures the share of runs with
complete records. The fraction of tokens captured remains unknown.
The [implementation record][implementation] names the tool behind the
one reported call, `cargo_test`.

## Try the sample

Use the [sample directory][sample] from the same revision as this README.
On GitHub, open the repository on this branch, select **Code → Download ZIP**
and extract it. Start in the directory containing this README. The
`v0.6.0` release archive predates the sample. Use that version of the CLI
with the data linked here.

You need no coding agent, real logs, Git checkout or existing ART settings.
This example runs locally and publishes nothing.

### Install the CLI

If `art --version` prints `art 0.6.0`, [run the report](#run-the-report).
For a fresh install, use [rustup][rustup] with the Rust 1.100.0 toolchain
and Cargo, a native C compiler and a linker. Make sure Cargo's `bin`
directory is on your `PATH`. To keep another ART version, add `--root`
with a new directory to the install command and put its `bin` first on
this shell's `PATH`.

```sh
cargo +1.100.0 install agent-run-tracker --version 0.6.0 --locked
art --version
```

Confirm `art 0.6.0` before continuing. The [release notes][release] identify
the source commit. Your project needs no Cargo dependency.

### Run the report

Choose one block. It copies the sample to a temporary directory and
points ART at an unused configuration path. ART builds the report in
memory and can create local state under `.art/` in that directory.
After installation, the report works offline.

**Linux · POSIX shell**

```sh
(
    set -eu
    box=$(mktemp -d)
    cp -R examples/first-report/data "$box/"
    export ART_CONFIG="$box/config.json"
    art --data-repo "$box" --repo demo report task 'gh:example/widget#42'
)
```

**Windows · PowerShell 7.4 or later**

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $box = [IO.Directory]::CreateTempSubdirectory('art-').FullName
    Copy-Item -LiteralPath ./examples/first-report/data -Destination $box -Recurse
    $previous = $env:ART_CONFIG
    try {
        $env:ART_CONFIG = Join-Path $box 'config.json'
        art --data-repo $box --repo demo report task 'gh:example/widget#42'
    } finally {
        $env:ART_CONFIG = $previous
    }
}
```

Check that one of the two runs is complete. The review succeeded but
its coverage is partial. Look for `missing_response_records`.

In a build from this checkout, the same command opens the Pretty view
by default. The review's coverage gap appears below its status.

```text
! run_01m9t077rddcfmcdtb0rk6btyv  review          succeeded / partial
  └─ missing_response_records
```

If `art report task --help` lists `--compact`, append it to the command
for an agent to read the same selected runs as rows of named fields.
For the complete result, omit any text flag and use `art --json` with
the same arguments. Where supported, `art --json --minify` sends the
entire report as one line of JSON.
If `art report --help` lists `breakdown`, use `report breakdown` in place
of `report task` to see token use by role and reported Run wall times.
Choose `--by status`, `--by harness` or `--by model` for another view.
See [work item breakdown](docs/cli-design.md#work-item-breakdown) for
clock checks, attribution limits and observed review rounds.
If `links` is available, use `report links` to verify explicitly recorded
[repair and retry scopes](docs/cli-design.md#repair-and-retry-evidence).
The breakdown counts overlapping requests once in the linked union.
See [reports and diagnostics](docs/cli-design.md#reporting--diagnostics-art-report).

If `art report --help` lists `compare`, try the [example cohort](examples/cohort.json)
with `art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json`.
The synthetic acceptance and the measured token lower bound come from
different sources. See [comparing work items](docs/cli-design.md#comparing-work-items)
for the evidence requirements and how shared Runs count.

## Connect a project

Check the [Adapter Guide][adapters] for supported sources and versions.
You can [verify IDs and discover readers][identity] offline without
opening a log. Installing ART or the [optional Agent Skill][skill]
grants no permission to collect or publish data.

With permission to read candidate logs and a verified native ID, you can
[locate a desktop session](skills/agent-run-tracker/references/locating.md)
for MiniMax Code, Codex Desktop or Claude Code Desktop. Check the installed
reader's `locate.supported` flag first.

After obtaining permission to collect, follow the [run workflow][workflow].
Confirm the destination, check `art --json run status` and [preview the
authorized range][preview] before importing it. For an existing run,
see [startup and recovery][recovery] or [older Windows pointers][windows].

## Data boundaries

Raw logs stay local. ART writes selected, redacted records to the data
repository. Run events live in JSONL. SQLite indexes can be rebuilt.
Review the records and validate the entire data root before sharing.
[Publication][publish] is optional and requires separate authorization.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en/data-flow-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/en/data-flow-light.svg">
  <img src="docs/images/en/data-flow-light.svg" alt="Selected records from local logs pass through redaction into Run JSONL. Reports use these records locally. Publishing them is a separate step that requires permission.">
</picture>

The [LaneFlow telemetry contract][contract] defines the event schema and
redaction rules. [Upgrades](docs/compatibility.md) move forward only and can
require data migration or a cache rebuild. Read the [release notes][releases]
before upgrading.

## Scripts and CI

Use `--json` for parsing. Check the [exit code][exit] and [report fields][reports].
A successful command can return `null` for unknown usage. Check
`coverage_warnings` before interpreting totals.

## Documentation and help

- [CLI reference][cli] · [Configuration and cache selection][config]
- [Build from a reviewed commit][build] · [Install the Skill][skill] · [Symposium][symposium]
- [Harness and model IDs](docs/registry.md) · [Architecture and commit mapping](docs/architecture.md)
- [Get help or report a problem][issues]. Keep private logs and credentials out of issues.

## License

[Apache License 2.0](LICENSE)

[sample]: examples/first-report/data/
[implementation]: examples/first-report/data/v1/repos/demo/runs/2026-12/run_01m9t0761tqytddpqpf3y53tbg.jsonl
[rustup]: https://rustup.rs/
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.6.0
[releases]: https://github.com/illusion-tech/agent-run-tracker/releases
[adapters]: docs/adapters.md
[identity]: skills/agent-run-tracker/SKILL.md#check-identity-offline
[skill]: skills/agent-run-tracker/references/installation.md
[workflow]: skills/agent-run-tracker/SKILL.md#bind-the-worktree-and-destination
[preview]: docs/cli-design.md#preview-identity-and-selection
[recovery]: docs/cli-design.md#startup-and-failure-recovery
[windows]: docs/cli-design.md#recover-an-older-windows-pointer
[publish]: docs/cli-design.md#publication-art-publish
[contract]: https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md
[reports]: docs/cli-design.md#reporting--diagnostics-art-report
[exit]: docs/cli-design.md#5-exit-code-contract
[cli]: docs/cli-design.md#4-command-tree
[config]: docs/cli-design.md#2-global-options--configuration-precedence
[build]: skills/agent-run-tracker/SKILL.md#check-or-install-the-cli
[symposium]: skills/agent-run-tracker/references/installation.md#optional-symposium-distribution
[issues]: https://github.com/illusion-tech/agent-run-tracker/issues
