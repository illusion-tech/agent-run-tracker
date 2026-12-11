# agent-run-tracker (`art`)

Trustworthy CLI (`art`) for collecting, deduplicating, redacting, and summarizing AI coding agent runs across Git repositories.

Implements the frozen contract defined in [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md). Run events carry `schema_version = 3`.

## Capabilities (v0.2)

- **Worktree-scoped CLI** with an active run in `<git-dir>/art/active-run.json`, optional user defaults, structured `--json` output and `--quiet` mode. See [configuration and exit codes](docs/cli-design.md) for command-specific behavior.
- **Stable Run ID (`run_<26-char lowercase Crockford Base32 ULID>`)**: strictly enforces the 128-bit upper bound (`0`–`7` leading character) and 48-bit millisecond timestamp + 80-bit CSPRNG layout.
- **Versioned Harness Adapters**:
  - `codex_desktop_jsonl` (`codex-desktop-0.1`) reads Codex Desktop session logs through `ingest codex`. Use `--from-ordinal` and `--to-ordinal` to select a Run. Preview shows pending calls, coverage gaps and the detected source. Upgrade dataset validators before publishing tool records with `status = unknown`.
  - `codex_cli_jsonl` (`codex-jsonl-0.2`): handles cumulative `turn.completed` snapshots via full `CounterStreamKey` baseline diffing (persisted across restarts in SQLite `counter_stream_baselines`) and separates entity `item_0` lifecycles from persisted `ingest_event_id`.
  - `claude_code_transcript` (`claude-code-transcript-0.1`): reads Claude Code session transcripts (`~/.claude/projects/<project>/<session>.jsonl`, plus subagent files) written by Desktop and the interactive CLI, engine 2.1.335 or later. Keeps the three disjoint input categories without inventing an input total, publishes one request per `message.id` and one tool per `tool_use` ID, and marks transcript Runs with `transcript_unrecorded_calls`. `--since-ms` / `--until-ms` import the requests that start in a range, in place, and preview and import report the selected requests and tools still pending. Stream-json, OTel and other harnesses' logs fail before writes. Records that earlier versions wrote from stream-json or OTel stay in their Run files, count for nothing and mark the Run's usage as missing (`retired_source`); importing the original transcript restores the observed usage.
  - `claude_code_otlp` (`claude-code-otlp-0.1`): reads the log events that Claude Code exports through OpenTelemetry, from a file of OTLP/JSON lines written by a local receiver, through `ingest claude-code-otel`. It names requests the transcript does not record, such as compactions, and their estimated cost. A session goes through one source: its OTel logs and its transcript share one anchor, and the writer and `art validate` reject a second source (`anchor_source_conflict`). Runs carry `otel_delivery_unconfirmed`, since nothing in a file proves every exported event arrived.
  - `antigravity_transcript` (`antigravity-transcript-0.1`): parses Antigravity local `transcript_full.jsonl` / `transcript.jsonl`, normalizes `input_tokens = uncached + cache_read`, keeps the model name as written (reports read an effort suffix of an unregistered name), approximates second-level request latency from paired tool starts, preserves `ui_status` tools, and supports step/time range slicing.
  - `minimax_code_session_jsonl` (`minimax-code-session-0.3`): reads MiniMax Code session logs (`<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<session>/messages.jsonl`), keys every record to the upstream ID that survives a rewrite of the history — a request to its `responseId`, a tool to its `toolCallId`, a child call to its own ID — so a log rebuilt by compaction or inherited by a fork keeps its identities, keeps the model name as written, normalizes the three disjoint input categories (`input_tokens = uncached + cache read + cache write`) and cross-checks the upstream total, publishes one request per assistant message and one tool per announced call, links orchestration child calls to their parent, publishes no tool duration (the log never states when a call was issued), keeps an interrupted reply's whole metering as an observed lower bound, and marks session Runs with `transcript_unrecorded_calls`. `--since-ms` / `--until-ms` import the requests created in a range, in place.
  - `zcode_session_store` (`zcode-session-store-0.1`): reads the usage tables of the ZCode session store (`<data-dir>/db/db.sqlite`), opened read-only in one read transaction, for sessions written by engine 0.16.9 or later. Publishes one request per attempt of a logical request and one tool call per call, keyed by the upstream ID alone and carrying only the digest of the session; publishes a turn once the engine has ended it, and an open turn under `--finalize`; states the time a tool ran itself (its start `time_to_first_output_ms` before `completed_at`, its length `duration_ms`); compares each turn with the engine's own total (`unreconciled_turns`), reports the wait before each `AskUserQuestion` runs (`question_wait_ms`) and marks session Runs with `transcript_unrecorded_calls`. `--since-ms` / `--until-ms` select whole turns by the time of the prompt that began them.
- **Canonical model IDs in reports**: records keep the model name upstream wrote (`raw_model_id`); reports name each model by its canonical ID from the model registry, whichever harness reached it, and list unregistered models. See [architecture section 3.4](docs/architecture.md).
- **Registered harness and model IDs**: the `agent-run-registry` crate holds the canonical harness IDs (`<publisher>/<product>/<surface>`) and model IDs (`<lab>/<model>`) for `art` and for every project that checks them. `run start` and `run restore` accept only a harness ID that the registry holds exactly, and `art validate` rejects a Run that names another. See [Harness and Model Registries](docs/registry.md).
- **Deterministic Rebase SHA Backfill**: two-step `original_oid -> main_oid` mapping from the final queued PR head commit sequence; updates both `primary_author` and `contributing` links and fails closed on ambiguity/squash.
- **Work items**: a Run links one or more work items (`gh:<owner>/<repo>#<number>`) at the start or with `run link-task` before its end, and cannot end without one. Each dataset records the work items of the repository that `data/v1/datasets.json` in the data repository declares; every writer and `art validate` refuse others. Reports count a Run of several work items whole under each. See [Work items](docs/cli-design.md#work-items).
- **Public dataset checks** screen run events before append. Validate the entire data root, including PR and task records, and review the diff before sharing. `art validate --base <REV>` also checks that a change only appends to the Run files a Git commit holds and removes none of its records. SQLite is a disposable local index.

## Command Tree

```text
art [--data-repo <PATH>] [--repo <NAME>] [--json] [--quiet] <COMMAND>

  init                     Write default data_repo / repo / db cache path to user config
  new-id                   Generate a contract-compliant Run ID (run_<ulid>)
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
    codex                  Import Codex Desktop or CLI JSONL into the active/specified run
    claude-code            Import Claude Code JSONL log into the active/specified run
    claude-code-otel       Import Claude Code OTLP/JSON log lines into the active/specified run
    antigravity            Import Antigravity transcript JSONL into the active/specified run
    mcode                  Import MiniMax Code session JSONL into the active/specified run
    zcode                  Import the usage tables of a ZCode session store into the active/specified run
    inspect                Dry-run parse & redaction check without writing to disk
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
```

## Quick start

Check `art --version`. If the CLI is missing, follow the
[installation steps](skills/agent-run-tracker/SKILL.md#check-or-install-the-cli).
Releases from `v0.3.2` are also published to crates.io:

```sh
cargo install agent-run-tracker --version 0.4.0 --locked
```

To build an approved commit instead, use Git to check it out, then run
`cargo install --locked --path "$src"` against that directory. This avoids
[Cargo's SHA-256 Git limitation](https://github.com/rust-lang/cargo/issues/14942).
Cargo cannot read this repository's SHA-256 history either, so a crates.io
package records no source commit; the release notes name the commit of each
published version. The project you track needs no Cargo dependency.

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

The Skill targets `art 0.4.0`.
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

- [CLI Design (`docs/cli-design.md`)](docs/cli-design.md) — command tree, config precedence, worktree active-run state, `--json` & exit code contracts, v0.3 roadmap.
- [Architecture & Data Flow (`docs/architecture.md`)](docs/architecture.md) — JSONL source-of-truth vs. derived SQLite cache, `counter_stream_baselines` persistence, redaction gate, and rebase SHA backfill.
- [Harness and Model Registries (`docs/registry.md`)](docs/registry.md) — canonical harness and model IDs, where they are checked, and how to register one.
- [Harness Adapter Guide (`docs/adapters.md`)](docs/adapters.md) — Codex Desktop, Codex CLI, Claude Code, Antigravity, MiniMax Code and ZCode mappings and adapter development.
- [Upstream Telemetry Contract](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md) — normative event schema and redaction redlines maintained in `illusion-tech/laneflow`.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
