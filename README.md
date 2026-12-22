# Agent Run Tracker (ART)

**English** · [简体中文](README.zh-CN.md)

ART links AI coding agent runs to Git commits and work items. It shows which
runs contributed to a change, which models and tool calls their logs recorded,
and how much of their usage you can verify.

It reads the logs of Claude Code, Codex, GitHub Copilot, Antigravity, MiniMax
Code, ZCode and OpenCode. Missing usage stays unknown, and ART never scores
code quality.

[Read a report](#read-a-report) · [Try the sample](#try-the-sample) · [Connect a project](#connect-a-project) · [Scripts and CI](#scripts-and-ci)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/en/overview-light.svg">
  <img src="docs/images/en/overview-light.svg" alt="ART links agent logs and a Git commit to issue 42. The report shows one run with complete coverage and one with partial coverage.">
</picture>

## Read a report

**Both runs succeeded. Why is the token total unknown?** In this
[synthetic example][sample], an implementation run links one commit to the work
item `gh:example/widget#42`. The review run also succeeded, but some of its
response records are missing, so only one of the two runs has complete
coverage. The report opens with what was observed and what is missing:

```text
ART  /  TASK  gh:example/widget#42   [UNCERTAIN]
Coverage        1 / 2 runs complete  ·  0 failed or cancelled
Tokens          unknown total
Observed        1,200 input tokens  ·  300 output tokens

RUNS ──────── 2/2 shown   ·   warnings 1/1 shown
! run_01m9t077rddcfmcdtb0rk6btyv  review          succeeded / partial
  └─ missing_response_records
✓ run_01m9t0761tqytddpqpf3y53tbg  implementation  succeeded / complete
```

The work item used at least 1,200 input tokens and 300 output tokens. The full
total is unknown, and `1 / 2` counts runs, not tokens, so it does not show how
many tokens are missing. Further down, the report counts one tool call; the
[implementation record][implementation] names the tool, `cargo_test`.

## Try the sample

The sample runs locally and publishes nothing. You need no coding agent, real
logs, Git checkout or ART settings.

Use the [sample directory][sample] from the same version as this README:
download **Source code (zip)** from the [v0.10.0 release][release], extract it,
and start in the directory that contains this README.

### Install the CLI

If `art --version` already prints a line that starts with `art 0.10.0`,
[run the report](#run-the-report).

**Prebuilt binary.** The [release][release] attaches binaries for Linux
(`x86_64` and `aarch64`, glibc 2.35 or later) and Windows (`x86_64`). Its notes
show how to verify a download with the build provenance attestation. Put the
executable in a directory on your `PATH`.

**From source.** This also works on macOS and other systems. You need
[rustup][rustup] with the Rust 1.100.0 toolchain, a native C compiler and a
linker, and Cargo's `bin` directory on your `PATH`:

```sh
cargo +1.100.0 install agent-run-tracker --version 0.10.0 --locked
art --version
```

To keep another ART version, add `--root` with a new directory to the install
command, and put its `bin` first on the `PATH` of this shell. Your project needs
no Cargo dependency.

### Run the report

Choose one block. It copies the sample to a temporary directory and points ART
at a configuration path that does not exist there, so your own settings stay
untouched. ART builds the report in memory, works offline, and can create local
state under `.art/` in the temporary directory.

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

Look for `missing_response_records` below the review run. Then try other
queries in place of `report task 'gh:example/widget#42'`:

| Question | Query |
| --- | --- |
| What is known about the incomplete review? | [`report runs 'gh:example/widget#42' --incomplete`](docs/cli-design.md#run-details-within-a-work-item) |
| How do tokens and wall time split by role? | [`report breakdown 'gh:example/widget#42'`](docs/cli-design.md#work-item-breakdown), or add `--by status`, `--by harness` or `--by model` |
| Which work repaired or retried earlier work? | [`report links 'gh:example/widget#42'`](docs/cli-design.md#repair-and-retry-evidence); this sample records none |

For an agent, append `--compact` to get a summary with named fields, or use
`art --json` for the full result and `art --json --minify` for the same result
on one line.

To compare similar work items, run the [example cohort](examples/cohort.json)
from the repository root:

```sh
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
```

The cohort file supplies synthetic acceptance results, and the Runs supply a
lower bound of the tokens spent.
[Comparing work items](docs/cli-design.md#comparing-work-items) explains the
evidence that a real comparison needs and how shared Runs count.

## Connect a project

Installing ART or the [optional Agent Skill][skill] grants no permission to
collect or publish data. Get that permission first. Then:

1. Check the [Adapter Guide][adapters] for the supported logs and versions. You
   can [verify IDs and discover readers][identity] offline, without opening a
   log.
2. Follow the [run workflow][workflow]: confirm where the data goes, check
   `art --json run status`, and start a Run.
3. Find the log. For MiniMax Code, Codex Desktop and Claude Code Desktop, ART can
   [locate the session](skills/agent-run-tracker/references/locating.md) by its
   native ID if you may read the candidate files.
4. [Preview the authorized range][preview], then import exactly that range.

If a Run was left open, see [startup and recovery][recovery], or
[older Windows pointers][windows].

## Data boundaries

Raw logs stay local. ART writes selected, redacted records to a data repository:
run events as JSONL files, and an SQLite index that it can rebuild from them at
any time. Review the records and validate the entire data root before you share
them. [Publication][publish] is optional and needs separate authorization.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/en/data-flow-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/en/data-flow-light.svg">
  <img src="docs/images/en/data-flow-light.svg" alt="Selected records from local logs pass through redaction into Run JSONL. Reports use these records locally. Publishing them is a separate step that requires permission.">
</picture>

The [LaneFlow telemetry contract][contract] defines the event schema and the
redaction rules. [Upgrades](docs/compatibility.md) only move forward and can
require a data migration, so read the [release notes][releases] first.

## Choose a display language

ART speaks English and Simplified Chinese:

```sh
art --lang zh-CN report task --help
art report task --lang=en --help
```

Set `ART_LANG=en` or `ART_LANG=zh-CN` to keep a preference. `--lang` overrides
it, and `--lang auto` follows the system for one invocation. Without a match,
ART uses English. Commands, flags, identifiers, Compact and JSON output are the
same in every language. See [language selection](docs/cli-design.md#display-language).

## Scripts and CI

Parse `--json` output, and check the [exit code][exit] and the
[report fields][reports]. A successful command can return `null` for unknown
usage, so read `coverage_warnings` before you interpret totals.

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
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.10.0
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
