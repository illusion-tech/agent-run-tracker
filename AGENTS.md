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

Before starting substantive work for an Issue or PR, check the shared local Git switch (stored in `<git-common-dir>/config`, never committed):

```sh
git config --bool --get art.telemetry.enabled
```

- `true`: read and follow `.agents/skills/art-telemetry/SKILL.md`.
- unset (exit code `1`): explain what `art` collects, its privacy boundaries, and persistence, and ask the developer before enabling or initializing.
- `false`: skip telemetry silently.

## Hard Boundaries

- Respect `docs/compatibility.md`: `agent-run-tracker` and `agent-run-registry` are published crates serving public historical datasets. Do not drop read-only compatibility or tighten validation without documenting the impact in `CHANGELOG.md`.
- Never commit raw session logs, prompts, tool arguments, derived SQLite caches (`telemetry.db`), local absolute paths, secrets, or actual bills.
- English is the normative language for docs, `CHANGELOG.md`, and distributed skills; CLI user-facing output ships in both `locales/en/` and `locales/zh-CN/`.
