---
name: art-governance
description: "Contributor governance for agent-run-tracker: Conventional Commits, paired canonical Harness/Model and optional Agent-Run trailers, PR review threads, files to change together, local verification, and release preparation."
---

# ART Governance

Use this skill when creating Issues, writing commits, opening PRs, addressing review feedback, preparing a release, or changing CLI, schema, registry or adapter behavior in `agent-run-tracker`.

## Issue and PR Workflow

- Default to one Issue per PR. Use `Closes #<issue>` in the PR body and `Refs: #<issue>` in commit trailers. A release PR needs no Issue.
- Keep scope narrow and document out-of-scope items, verification results, and compatibility impact in the PR description.
- When addressing PR review feedback:
  - Reply directly on **every** handled review thread citing the fix commit SHA and exact change.
  - Leave threads open so the reviewer can re-verify and resolve them.

## Commit Convention

Use Conventional Commits (e.g., `feat(pricing): ...`, `fix(store): ...`, `docs(governance): ...`).

- Do **not** use `Co-authored-by` or `Made-with:` for AI tools or models (human co-authors remain allowed above `Refs:`).
- `art --json registry check` verifies **only** that two strings are exact registered canonical IDs; it does **not** prove which harness or model actually ran in the session.
- Append paired `Harness:` and `Model:` trailers **only** when both actual session identities are independently evidenced **and** pass `registry check`:

```sh
art --json registry check --harness <publisher/product/surface> --model <lab/model>
```

```text
<type>[optional scope]: <concise summary>

<body: why, contract change, compatibility impact>

Harness: <canonical harness ID>
Model: <canonical model ID>
Agent-Run: <optional: run_<26-char lowercase Crockford Base32 ULID>>
Refs: #<issue>
```

- If either actual identity is unavailable/uncertain or an observed model is not yet in the released registry, **omit the entire `Harness:` / `Model:` pair** (and omit `Agent-Run:` from the commit trailer rather than inventing a `Model:`). Never substitute a nearby brand, UI label, family name, or directory name; record which field was unknown or unregistered in the PR description/receipt instead.
- `Agent-Run:` is optional and used only when the commit genuinely belongs to a Run and telemetry is enabled for the session: local `art.telemetry.enabled` is `true`, or the `AGENTS.md` fresh-clone fallback gave a confirmed `true` (see `.agents/skills/art-telemetry/SKILL.md`).
- Never record volatile aggregates (tokens, latency, cost, or `Effort:`) in commit messages.

## Compatibility and Synchronization

`agent-run-tracker` and `agent-run-registry` are published crates with real downstream data repositories:

- Follow `docs/compatibility.md`: distinguish read-only reporting/cache compatibility for historical records from write-time and `art validate` checks.
- When a PR changes CLI behavior, schemas, registries, pricelists, or adapters, update these in the same PR:
  - `docs/` (normative docs, `docs/sources/`, `docs/registry.md`, `docs/compatibility.md`)
  - `locales/en/` and `locales/zh-CN/` (for any user-facing CLI text)
  - `skills/agent-run-tracker/` (the portable end-user Skill)
  - `CHANGELOG.md` (when user-visible behavior or upgrade steps change)
- Keep `.agents/skills/` as the sole copy of repo-internal skills; do not duplicate into tool-specific directories.

## Local Verification

Run these checks before opening or updating a PR:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

When dependencies or `Cargo.lock` change, also verify:

```sh
cargo-deny --locked check advisories
```

## Preparing a Release

Merging a new workspace version to `main` starts `.github/workflows/release.yml`, which waits for a maintainer's approval in the `release` environment and then publishes both crates, the tag and the GitHub Release. The release PR contains:

1. **Version**: `[workspace.package].version` and the `agent-run-registry` requirement in `Cargo.toml`, then `Cargo.lock`.
2. **Changelog**: rename `## Unreleased` to `## <version>` and edit it for readers of the release notes: "Highlights" says what users can do, and "Upgrading" says what they must do or check. Compare it with every merged PR since the last tag, so that nothing visible to users is missing. Rules and field lists belong in `docs/`.
3. **Pinned versions in text**: `README.md`, `README.zh-CN.md`, and `skills/agent-run-tracker/` (find them with `git grep -nF "<old version>"`).
4. **Registries and prices**, when they are refreshed: follow `docs/registry.md`.

Approving the release PR does not approve the release. After the workflow has run, check the release at the commit that landed on `main`: both crates on crates.io, the tag, two archives for each target in `release.yml`, `SHA256SUMS`, and the build provenance attestations. If publishing stopped halfway, resume the same workflow run on the same commit. crates.io never takes a version twice, so if that commit cannot be released as it is, fix the cause and release the next patch version of both crates.

Only then move the pin in the data repository (`art-version.json`), in a PR of its own. Until then, do not publish records that only the new release can validate.
