---
name: art-governance
description: Prepare ART Issues, commits, pull requests and releases. Check attribution, compatibility, paired documentation, local verification and review replies.
---

# ART governance

Start with [AGENTS.md](../../../AGENTS.md) for the reading order, consent
and privacy rules. If recording is enabled, follow
[art-telemetry](../art-telemetry/SKILL.md) before substantive Issue or PR work.

## Issue and PR workflow

Default to one Issue per PR. Put `Closes #<issue>` in the PR body and
`Refs: #<issue>` in the commit. A release PR needs no Issue.

Explain the user-visible effect, scope exclusions, compatibility impact
and what was actually tested. Reply on **every** handled review thread with
the fix commit SHA and exact change. Leave it open for the reviewer to
verify and resolve.

## Commit convention

Use Conventional Commits. Human co-authors may appear above `Refs:`.
Never use `Co-authored-by` or `Made-with:` for an AI tool or model.
Keep volatile metrics such as tokens, latency, cost and `Effort:` out of Git.

1. Establish the actual session surface and model independently.
2. Check both spellings with the released registry.

   ```sh
   art --json registry check --harness "$harness" --model "$model"
   ```

3. Include both trailers only if the evidence and exact checks succeed.
   The registry proves spelling alone. If either identity is uncertain or
   unregistered, omit both and `Agent-Run:`. Identify the gap in the PR or
   receipt. Never substitute a family, directory or UI label.
4. Add the optional Run trailer only for work genuinely recorded with
   repository consent. Verify and link each such commit by full original ID.

```text
<type>[optional scope]: <summary>

<reason and compatibility impact>

Harness: <publisher/product/surface>
Model: <lab/model>
Agent-Run: <run_id>
Refs: #<issue>
```

## Compatibility and synchronization

Check the [upgrade guide](../../../docs/compatibility.md) separately for
historical reads, new writes and validation. Keep the following together
in the same PR whenever the corresponding behavior changes. Review
all affected reference pages and portable instructions for every change.

| Change | Update and verify |
| --- | --- |
| CLI, JSON or schema | [Command reference](../../../docs/cli-design.md), [architecture](../../../docs/architecture.md), diagnostics and both CLI locales |
| Reader or host workflow | [Source contract and index](../../../docs/adapters.md), portable source instructions, capability and replay tests |
| Identifiers or prices | [Registration evidence](../../../docs/registry.md), embedded data and registry tests |
| User workflow or upgrade | [Portable Skill](../../../skills/agent-run-tracker/SKILL.md), affected examples, compatibility guide and [release notes](../../../CHANGELOG.md) |

Keep internal policy in `.agents/skills/`. Check relative links after
moving a section. Verify that a copied portable Skill works on its own.

## Local verification

Before opening or updating a PR, run the workspace checks.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

If a dependency or `Cargo.lock` changes, also run
`cargo-deny --locked check advisories`. For a release, test note extraction
with `bash .github/scripts/release_test.sh` and check both packages
using [the workflow's packaging function](../../../.github/scripts/release.sh).

## Preparing a release

1. Compare all merged PRs against the last public tag. Set the workspace
   version and exact `agent-run-registry` requirement in `Cargo.toml`.
   Refresh `Cargo.lock` and check the dependency diff.
2. Rename the `## Unreleased` changelog section to `## <version>`. In **Highlights** describe
   what users can do. In **Upgrading** describe the steps they must take.
   Keep detailed contracts in the reference pages. Keep prior notes
   accessible from the release history.
3. Find the old version in both READMEs, the registry README and the
   portable Skill. Update installation pins and verify examples. Keep
   historical version limits only where they still affect a decision.
   Follow the registry rules for any data refresh.
4. The PR runs candidate builds and assembly. Merging the version to
   `main` starts [Release](../../../.github/workflows/release.yml).
   The `release` environment needs separate maintainer approval before
   publishing either crate, the tag or the GitHub Release.
5. Verify both crates on crates.io, the tag and the Release against the
   landed commit. For every workflow target, verify both archives,
   `SHA256SUMS` and the build provenance attestations.
6. Resume a partial publication on the **same run and commit**. A version
   cannot be uploaded twice. If the commit cannot ship, fix the problem
   and release the next patch of both crates.

Move `art-version.json` in a separate data repository PR only after
verification. Until the validator supports them, keep records using new
formats out of shared data.
