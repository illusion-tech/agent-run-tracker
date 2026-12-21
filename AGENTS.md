# Agent Instructions

This repository uses a single source of truth for agent contributor guidance.

- **`.agents/skills/`** holds **repo-internal development skills** for contributors working on `agent-run-tracker` itself. Do not duplicate them into tool-specific copies.
- **`skills/agent-run-tracker/`** holds the **portable end-user Skill** distributed alongside releases for consumers using `art` in other repositories.

## Read First

1. `README.md`
2. `docs/architecture.md`
3. `docs/cli-design.md`
4. `docs/compatibility.md`
5. `docs/registry.md`

## Repo-Internal Skills

- `.agents/skills/art-governance/SKILL.md` — commit attribution, review thread replies, compatibility/i18n/user-skill synchronization, and local verification checks.
- `.agents/skills/art-telemetry/SKILL.md` — optional dogfooded `art` telemetry for `agent-run-tracker` development (dataset `agent-run-tracker` on `illusion-tech/laneflow-agent-runs`).

## Telemetry Opt-In Check

Before starting substantive work for an Issue or PR, read **only** this repository's shared local Git config (never global or system scopes, which must not count as opt-in for this repository):

```sh
git config --local --bool --get art.telemetry.enabled
```

(If `extensions.worktreeConfig` is enabled, read and write `<git-common-dir>/config` via `--file` instead of `--local` so linked worktrees share the same consent.)

- `true`: read and follow `.agents/skills/art-telemetry/SKILL.md`. A confirmed `true` from the [fresh-clone fallback](#fresh-clone-fallback) counts the same for this session.
- unset (exit code `1`): apply the [fresh-clone fallback](#fresh-clone-fallback). If it gives no answer, explain what `art` collects, its privacy boundaries, and persistence, and ask the developer before enabling or initializing. Skip without asking only in an [unattended session](#unattended-sessions), and do not write `false` then.
- `false`: skip telemetry silently.
- invalid value or config error (any other non-zero exit code): report the error, do not overwrite the setting, skip telemetry, and continue the primary task.

### Unattended Sessions

A session is unattended only when no developer can receive and answer a question during it: scheduled or triggered jobs, CI, and batch runs started without a conversation. A session in which the developer can read and answer messages is attended wherever it runs, including cloud, remote, mobile, and agent-platform sessions, and even when replies take hours. Where the session runs, or how long the developer takes to reply, never makes it unattended.

Ask before substantive work begins. While the answer is pending the primary task may continue; start the Run only after the developer agrees, and do not record or backfill the work done before it.

### Fresh-Clone Fallback

Cloud and other ephemeral sessions start from a fresh clone, so the local setting is always unset there, and anything written to it ends with the clone. A developer may keep a standing answer by setting `AGENT_RUN_TRACKER_TELEMETRY` in an environment of their own that the session runs in, such as their personal cloud environment's variables.

The variable's name only scopes it to this repository; it is no evidence of who set it, and a shared workspace, an organization template, or a reused session can pass it on. Use it only when the local setting is unset **and** you can confirm its source: the platform running the session shows the variable in an environment that belongs to the developer, not one shared by an organization, inherited from a template, or of unknown origin. If you cannot confirm that, treat it as not set. Then:

- `true` or `false`: the developer's answer, for this session only. Do not write it to the local setting. Say in your first reply that it came from `AGENT_RUN_TRACKER_TELEMETRY` and where it was set, then continue as for that value.
- not set or empty: no answer; ask as above, or skip in an unattended session, writing nothing.
- any other value: say that `AGENT_RUN_TRACKER_TELEMETRY` is invalid and that it accepts only `true` or `false`, without repeating its value in the conversation, logs, or records. Write nothing, do not enable telemetry, and continue the primary task.

This does not relax the rule that global or system Git config never counts as opt-in, and an agent never sets the variable for the developer. When you ask in a session whose clone will be discarded, also tell the developer that their answer lasts only for this clone, and that setting `AGENT_RUN_TRACKER_TELEMETRY` in an environment of their own keeps it for later sessions. `AGENT_RUN_TRACKER_TELEMETRY_PUBLISH` records the publishing preference under the same rules (`.agents/skills/art-telemetry/SKILL.md` §1).

## Hard Boundaries

- Respect `docs/compatibility.md`: `agent-run-tracker` and `agent-run-registry` are published crates serving public historical datasets. Do not drop read-only compatibility or tighten validation without documenting the impact in `CHANGELOG.md`.
- Never commit raw session logs, prompts, tool arguments, derived SQLite caches (`telemetry.db`), local absolute paths, secrets, or actual bills.
- English is the normative language for docs, `CHANGELOG.md`, and distributed skills; CLI user-facing output ships in both `locales/en/` and `locales/zh-CN/`.
