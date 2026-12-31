# Agent Instructions

## Read First

Use the [documentation map](docs/README.md) to find a task. Read these
references before changing the project.

1. [README](README.md) — installation, a reproducible report and the first Run.
2. [Architecture](docs/architecture.md) — identities, ownership, writes and projection.
3. [CLI](docs/cli-design.md) — commands, diagnostics and recovery.
4. [Compatibility](docs/compatibility.md) — read, validation and upgrade boundaries.
5. [Registries](docs/registry.md) — IDs, evidence and public prices.

## Repo-Internal Skills

- [art-governance](.agents/skills/art-governance/SKILL.md) governs Issues,
  commits, PRs, review replies, verification and releases.
- [art-telemetry](.agents/skills/art-telemetry/SKILL.md) governs optional
  recording of our own development in the `agent-run-tracker` dataset of
  `illusion-tech/laneflow-agent-runs`.

Keep contributor skills only in `.agents/skills/`. The
[portable Skill](skills/agent-run-tracker/SKILL.md) ships to other projects.
Keep it self-contained and free of this repository's local policy.

## Telemetry Opt-In Check

Before substantive Issue or PR work, check **only the repository's shared
local Git configuration**. Global, system and worktree-specific settings
cannot opt this repository in.

```sh
git config --local --bool --get art.telemetry.enabled
```

With `extensions.worktreeConfig` enabled, use `--file <git-common-dir>/config`
instead of `--local` for all reads and writes. Resolve the shared path with
`git rev-parse --path-format=absolute --git-common-dir`.

| Result | Action |
| --- | --- |
| `true` | Follow [art-telemetry](.agents/skills/art-telemetry/SKILL.md) before starting a Run. |
| `false` | Skip telemetry silently. |
| Unset (exit 1) | Apply the [fresh-clone fallback](#fresh-clone-fallback). If unanswered, ask before enabling or initializing. |
| Invalid value or other config error | Report the error, leave the setting untouched, skip telemetry and continue the task. |

Explain what ART collects, what stays private and how the choice persists.
Opting in covers the redacted usage, model and tool metadata of **every**
session of the developer that works on this project's development tasks. It
includes delegated children, continued sessions and usage from before the
answer. Say so in the question, then do not ask again for each session or
source. The developer names anything to leave out. Publication still needs
its own approval. See the
[consent scope](.agents/skills/art-telemetry/SKILL.md#consent-scope).

Ask before substantive work. Continue the primary task while waiting.
Start recording only after consent. Once given, it also covers the earlier
usage of the task at hand.

### Unattended Sessions

Skip an unanswered choice without writing `false` only when no developer
can receive and answer a question, as in CI, scheduled jobs or unattended
batch runs. Interactive cloud, remote, mobile and agent-platform sessions
are attended even when replies take hours.

### Fresh-Clone Fallback

Only when the local setting is absent, the platform may show
`AGENT_RUN_TRACKER_TELEMETRY` in an environment that belongs to this
developer. Verify ownership independently. Treat shared, template,
inherited and unknown settings as absent. Never set it for the developer.

- `true` or `false` supplies this session's answer. In the first reply name
  the variable and where it was set. Follow that answer without persisting it.
- An absent or empty value supplies no answer. Ask as above. For a disposable
  clone, explain that the choice lasts for the clone and that the developer
  can use their own environment to keep it across sessions.
- For any other value, explain the accepted values without printing the
  actual value anywhere. Write nothing, skip telemetry and continue.

The same provenance and persistence rules apply to the publishing
preference `AGENT_RUN_TRACKER_TELEMETRY_PUBLISH`. See
[publication mode](.agents/skills/art-telemetry/SKILL.md#1-local-switch-arttelemetryenabled).

## Hard Boundaries

- Both published crates serve historical datasets. Preserve read-only
  compatibility. Document any loss of readability or tighter validation
  and its impact in [CHANGELOG.md](CHANGELOG.md).
- Never commit raw logs, prompts, tool arguments, secrets, local absolute
  paths, actual bills or derived SQLite caches such as `telemetry.db`.
- Write normative docs, the changelog and distributed skills in English.
  Ship CLI text in `locales/en/` and `locales/zh-CN/`.
