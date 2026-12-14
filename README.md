# agent-run-tracker (`art`)

Trustworthy CLI (`art`) for collecting, deduplicating, redacting, and summarizing AI coding agent runs across Git repositories.

Implements the frozen contract defined in [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md). Run events carry `schema_version = 3`.

ART keeps no compatibility with its historical versions and migrates
forward only: releases may break, upgrades are migrations and rebuilds,
and harness formats are read at their named generations. See
[compatibility](docs/compatibility.md).

## Capabilities

- **Worktree-scoped CLI** with an active run in `<git-dir>/art/active-run.json`, optional user defaults, structured `--json` output and `--quiet` mode. See [configuration and exit codes](docs/cli-design.md) for command-specific behavior.
- **Stable Run ID (`run_<26-char lowercase Crockford Base32 ULID>`)**: strictly enforces the 128-bit upper bound (`0`–`7` leading character) and 48-bit millisecond timestamp + 80-bit CSPRNG layout.
- **Versioned harness adapters**: eight sources, Codex CLI and Codex Desktop, Claude Code transcripts and OTel logs, Antigravity, MiniMax Code, ZCode and OpenCode. The [adapter guide](docs/adapters.md) lists them with the adapter version of each and leads to the page of every source.
- **Canonical model IDs in reports**: records keep the model name upstream wrote (`raw_model_id`); reports name each model by its canonical ID from the model registry, whichever harness reached it, and list unregistered models. See [architecture section 3.4](docs/architecture.md).
- **Registered harness and model IDs**: the `agent-run-registry` crate holds the canonical harness IDs (`<publisher>/<product>/<surface>`) and model IDs (`<lab>/<model>`) for `art` and for every project that checks them. `run start` and `run restore` accept only a harness ID that the registry holds exactly, and `art validate` rejects a Run that names another. See [Harness and Model Registries](docs/registry.md).
- **Deterministic Rebase SHA Backfill**: two-step `original_oid -> main_oid` mapping from the final queued PR head commit sequence; updates both `primary_author` and `contributing` links and fails closed on ambiguity/squash.
- **Work items**: a Run links one or more work items (`gh:<owner>/<repo>#<number>`) at the start or with `run link-task` before its end, and cannot end without one. Each dataset records the work items of the repository that `data/v1/datasets.json` in the data repository declares; every writer and `art validate` refuse others. Reports count a Run of several work items whole under each. See [Work items](docs/cli-design.md#work-items).
- **Public dataset checks** screen run events before append. Validate the entire data root, including PR and task records, and review the diff before sharing. `art validate --base <REV>` also checks that a change only appends to the Run files a Git commit holds and removes none of its records. SQLite is a disposable local index.
- **Publication**: `art publish --task <TASK_ID> --via pr|push` sends the Runs of a work item, with its PR and task records, to the remote of the data repository from a temporary worktree, after the same validation and baseline check as the data repository's CI; the working tree of the data repository stays as it is. `--via pr --auto-merge` opens one pull request per work item and turns on its auto-merge while its head is the pushed commit. `git` and `gh` use the existing login; ART reads no token. See [Publication](docs/cli-design.md#publication-art-publish).

## Command Tree

```text
art [--data-repo <PATH>] [--repo <NAME>] [--json] [--quiet] <COMMAND>

  init                     Write default data_repo / repo / db cache path to user config
  new-id                   Generate a contract-compliant Run ID (run_<ulid>)
  registry
    lookup                 Find registered harness and model IDs by name
    check                  Check exact harness and model IDs
  run
    start                  Start a run, write run_started JSONL, set worktree active run
    status                 Show the active run bound to the current Git worktree
    link-task              Link work items to the active/specified run before its end
    link-commit            Link a Git commit OID (default: HEAD) to the active/specified run
    end                    End a run from its saved start (explicit --run keeps the pointer)
    clear-ended <RUN_ID>   Verify the saved end and release the matching worktree pointer
    restore                Rebuild an ended Run under its original ID to collect it again
    list                   List runs (filterable by --task / --status)
  ingest
    capabilities           List supported log formats and ranges for a registered harness
    codex                  Import Codex Desktop or CLI JSONL into the active/specified run
    claude-code            Import Claude Code JSONL log into the active/specified run
    claude-code-otel       Import Claude Code OTLP/JSON log lines into the active/specified run
    antigravity            Import Antigravity transcript JSONL into the active/specified run
    mcode                  Import MiniMax Code session JSONL into the active/specified run
    zcode                  Import the usage tables of a ZCode session store into the active/specified run
    opencode               Import the sessions of an OpenCode session store into the active/specified run
    inspect                Preview models, engine version, bounds and redaction without writing
  sync
    pr                     Backfill PR -> main SHA mapping into prs/<bucket>/pr-<n>.json
    task                   Record no-PR task closure state into tasks/<bucket>/task-<n>.json
    rebuild                Rebuild local SQLite derived cache from JSONL source of truth
  report
    task <TASK_ID>         Task-level PR rework, token, effort, tool-time & run coverage
    summary                Cross-task counts, PR rework and model/effort distribution
    doctor                 Find run gaps, unresolved commits and unknown PR rework counts
  validate [DATA_REPO]     Validate JSONL schema, redaction rules, and ingest_event_id uniqueness;
                           --base <REV> also checks append-only changes against a commit
  publish                  Publish the records of a work item or Run to the data repository's remote
```

## Quick start

Check `art --version`. If the CLI is missing, follow the
[installation steps](skills/agent-run-tracker/SKILL.md#check-or-install-the-cli).
For an approved release, set `$art_version` to its numeric version. The
registry and capability queries below require a build containing these
commands. Published 0.5.2 predates them.

```sh
cargo install agent-run-tracker --version "$art_version" --locked
```

To build an approved commit instead, use Git to check it out, then run
`cargo install --locked --path "$src"` against that directory. This avoids
[Cargo's SHA-256 Git limitation](https://github.com/rust-lang/cargo/issues/14942).
Cargo cannot read this repository's SHA-256 history either, so a crates.io
package records no source commit; the release notes name the commit of each
published version. The project you track needs no Cargo dependency.

### Check IDs and sources offline

With the CLI installed, these commands need no checkout, configuration
or tracking. Confirm the actual entry point and model before checking
the exact IDs. For an identity-only task, stop after the check.

```sh
art --json registry lookup --harness "MiniMax Code" --model MiniMax-M4
art --json registry check --harness minimax/minimax-code/desktop --model minimax/MiniMax-M4
art --json ingest capabilities --harness minimax/minimax-code/desktop
```

The last command describes supported formats without probing the machine.
For an authorized MiniMax Code preview, set `$log` to the verified
`messages.jsonl` and use the inclusive creation times of this task's
first and last requests for `$start` and `$end` in Unix milliseconds.

```sh
art --json ingest inspect mcode --file "$log" --since-ms "$start" --until-ms "$end"
```

Check [identity and bounds](docs/cli-design.md#preview-identity-and-selection)
and pending tools. Preview leaves the Run and data repository untouched.
Never add `--finalize` to a live source.

### Record an authorized Run

In that project's Git worktree, check `art --json run status`. The CLI in
this checkout [refuses conflicting starts](docs/cli-design.md#startup-and-failure-recovery).
Releases before `v0.3.0` lack this protection and the cleanup command. See
[Windows pointer recovery](docs/cli-design.md#recover-an-older-windows-pointer)
if an older CLI saved a drive-relative data root. Follow the
[run workflow](skills/agent-run-tracker/SKILL.md) to bind the project and data
root, start only when idle, import a bounded export and verify the outcome.
The workflow also covers tasks without a commit or supported export.
You can read it directly without installing a Skill.

## Install the Agent Skill

Use the Skill and CLI from the same release or approved commit.
Set `$rev` to a reviewed full commit ID **containing the Skill** and `$src`
to a new absolute checkout path. For a release, use the commit its tag
points to. Reuse the verified checkout if you just installed the CLI.

```sh
git clone --no-checkout https://github.com/illusion-tech/agent-run-tracker.git "$src"
git -C "$src" switch --detach "$rev"
git -C "$src" rev-parse HEAD
```

Stop if any command fails or the printed ID differs from `$rev`.

### Direct installation in any Git project

Copy the entire `skills/agent-run-tracker` directory from that checkout into
a skill directory your agent reads. For example, if `$skills` names an
existing user-level or project-level skill directory, use the following
POSIX shell command. Review any existing installation before replacing it.

```sh
test -d "$skills" && test ! -e "$skills/agent-run-tracker" &&
  cp -R "$src/skills/agent-run-tracker" "$skills/"
```

Check that `agent-run-tracker/SKILL.md` and its `references/` are present.
The installed copy works without the checkout, Symposium or a Cargo workspace.

### Optional Symposium distribution

For an existing Symposium setup, add the following entry to its user
configuration. Substitute the absolute path to the pinned checkout's
`skills/` directory. Keep the checkout available for future syncs.

```toml
[[registry]]
name = "art-local"
path = "<checkout>/skills"
```

From the intended Cargo workspace, confirm the registry source in
`symposium status`, enable the Skill and check its state.

```sh
symposium status
symposium use agent-run-tracker
symposium status
```

With Symposium 0.7.0, this [standalone registry skill](https://symposium.dev/reference/plugin-source.html)
stays dormant until [enabled by name](https://symposium.dev/reference/symposium-use.html).
The package defines no hooks or MCP servers. Symposium itself syncs agent
settings and can register its own hooks. Use direct installation if those
changes are unwanted.

### Compose with project policy

Installing the Skill, authorizing collection in a project and publishing
data are separate decisions. A repository Skill can delegate with a short
instruction like this.

> Check this project's local tracking preference. If enabled, provide the
> approved repository key, data root and task to the `agent-run-tracker`
> Skill. Apply this project's commit rules to the returned ID. Follow local
> policy for missing adapters and obtain authorization before external
> issue creation or publication.

## Documentation

- [CLI Design (`docs/cli-design.md`)](docs/cli-design.md) — command tree, config precedence, worktree active-run state, `--json` & exit code contracts, and the commands that are not built.
- [Architecture & Data Flow (`docs/architecture.md`)](docs/architecture.md) — JSONL source-of-truth vs. derived SQLite cache, `counter_stream_baselines` persistence, redaction gate, and rebase SHA backfill.
- [Harness and Model Registries (`docs/registry.md`)](docs/registry.md) — canonical harness and model IDs, where they are checked, and how to register one.
- [Harness Adapter Guide (`docs/adapters.md`)](docs/adapters.md) — the sources with the adapter version of each, a page per source with its contract, the rules the sources share (range import, identity mapping), and how to add a source.
- [Compatibility (`docs/compatibility.md`)](docs/compatibility.md) — no compatibility with historical versions: releases may break, upgrades migrate forward only, and harness formats are read at their named generations.
- [Upstream Telemetry Contract](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md) — normative event schema and redaction redlines maintained in `illusion-tech/laneflow`.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
