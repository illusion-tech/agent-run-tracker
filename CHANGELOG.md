# Changelog

The release workflow extracts the section for the workspace version and
adds installation and verification steps. See the [upgrade guide](docs/compatibility.md)
for data formats, cache changes and the order in which to upgrade.

## Unreleased

### Highlights

- **Repeat queries faster** (#250, #254). `report` and `run list` keep a
  cache and reuse it while the data repository is unchanged, instead of
  loading every record again. Without `--db` or `default_db_path` it is in
  `.art/projections/` of the data repository, which Git ignores. Any
  changed file, another dataset or another `art` program loads again. If
  the cache cannot be used, queries load in memory as before. Pass
  `--db :memory:` to write no cache. `report compare` and `sync rebuild`
  still load every time.
- **Recover a completed T3 Codex turn** (#241). A command completion
  written after `task_complete` can update its original attempt while
  the turn keeps the same requests and usage. Preview the original
  selection again before importing. For a nested Code Mode process,
  keep the matching local command in the T3 pages. The preview flags
  commands that cannot be tied to an outer script. Ambiguous matches still fail.
  Existing records and end declarations need no migration.
- Verify which T3 backfill requests came from each reviewed Codex or
  Antigravity source (#239). Preview and confirm `--receipts-only` on an
  ended Run to add evidence without changing usage, outcomes or ownership.
  A Codex request stays unverified when the model or effort used in its
  measurement depends on rows outside the reviewed interval.

### Upgrading

- `report` and `run list` now write to the local state of the data
  repository by default. `describe` lists `local_state` for them under
  `without_db`.
- The SQLite cache has layout 57. ART rebuilds a cache file of another
  layout on first use. Versions with different layouts can share a cache
  path, but each replaces the content of the other. Before upgrading, stop
  every process that has the cache file open: the layout is checked only
  when a file is opened.
- Older Runs remain readable. Upgrade readers and validators before
  sharing `hosted_backfill_import` facts. ART 0.13.0 rejects them. A
  cache rebuild alone cannot supply missing source evidence.

## 0.13.0

### Highlights

- **Check the destination before starting work** (#203, #208).
  `art --json preflight` checks the dataset, work item, pinned release
  and current Run offline. Use `ingest capabilities --workflow` to check
  what evidence a specific reader needs for delegation, engine switches
  or replay.
- **Retry a write safely** (#200, #202, #204). Save the Run ID and pass
  it back with `--expect-run` so a delayed retry cannot end a successor's
  Run. Use `--expect-selection` to confirm an ordinary import against its
  preview. JSON errors tell you when to retry, check the target or review
  a fresh preview. Query `art --json describe run end` for the command's
  arguments, results and side effects.
- **Resume interrupted collection** (#205, #206). Plan a T3 task across
  engines with `art ingest t3 --pages --plan`. For Codex Desktop and T3
  timeline imports, use `--checkpoint FIRST LAST` to save progress locally.
  `art run checkpoints` shows confirmed ranges, unfinished batches and
  missing evidence. Recheck the sources before declaring the Run complete.
- **Account for delegated work** (#197, #198). ART can import a Codex
  child's own requests without counting copied parent history twice.
  T3 imports handle escaped thread IDs, keep a Claude Code delegate's
  work separate and identify compaction calls that lack attribution.
- **Identify competing Codex imports** (#234). When two Runs compete to
  register the primary source for a process, the rejected import now
  reports `conflicting_host_claim` even if the other Run commits during
  the ownership checks. Check the owning Run before trying again.
- **Check coverage before ending a Run** (#201). `art run readiness`
  distinguishes measured zero usage from missing evidence. Find older
  Runs with no measurements using `art report runs <TASK_ID> --unmeasured`,
  even if their original declaration was `complete`.
- **Release a worktree when there is no issue or PR** (#207). Preview
  and confirm `run shelve` or `run abandon`. Inspect the private receipts
  with `run drafts` and resume shelved work with `run resume` once it has
  a task. Drafts keep their evidence outside reports and publication.
- **Read just the task fields you need** (#209, #219, #222). Select
  `--fields total_runs,total_tokens,metric_coverage.total_tokens` on a
  JSON task report and page through details with `--limit` and `--offset`.
  ART opens new report caches faster and reuses queries on each connection.
  `report doctor` now explains why an entire commit rewrite chain failed.
- **Refresh offline lookups.** The December 30 catalog adds
  `aleph-alpha/bienenelfe-1`. It has no verified first-party price in ART.
  Rechecking the existing rates changed no amounts or effective dates.
- **Find a procedure by task.** The documentation map links to focused
  command and architecture references. The portable Skill separates
  installation, direct collection, T3, recovery and publication.

### Upgrading

- **Update publishing scripts first.** Every changed publication requires
  a fresh `art publish --dry-run` with the intended destination and merge
  options. Review the files, then replace `--dry-run` with `--expect-scope`
  and the top-level `selection` value. Renew old member confirmations too.
  Direct pushes require matching fetch and push repositories. PR retries
  check the full branch tree even when no push is needed.
- **Upgrade readers and validators before sharing new evidence.**
  ART 0.12.1 cannot read `codex_child_history` or validate delegated
  Claude Code Runs and hosted compactions. Update the data repository's
  pin after verifying this release. Existing valid records need no edits.
  Preview previously rejected sessions again from the authorized originals.
  Verify delegated threads against their parent launches before import.
- **Rebuild local reports** with `art sync rebuild` for SQLite layout 56.
  Writers rebuild the local claim catalog at version 22. Resolve duplicate
  Claude Code compaction claims across Runs before rebuilding. Replays
  that conflict with inherited Codex evidence now fail the whole batch.
- **Keep private progress with the original checkout.** Upgrade every
  reader and writer sharing the checkout before using drafts. Preserve
  draft receipts, pending records and checkpoint journals. Older clients
  can count drafts or miss a checkpoint. After an interrupted write, check
  the saved steps and local status before retrying.
- **Opt in to guarded writes.** Use `--expect-run` on the first attempt
  and every retry that targets the active Run. Add `--require-ready` to
  `run end` to reject an unsupported declaration. Without it, the default
  remains `complete` even if no usage was recorded. Ordinary imports still
  support one-step writes.
- **Update strict JSON and Rust consumers.** Allow the new diagnostic
  and coverage fields. Read stderr one JSON line at a time and retain
  stdout on failure. Pass `--minify` only once. Rust publishers must use
  `publish_scoped` to confirm changes. See the
  [compatibility guide](https://github.com/illusion-tech/agent-run-tracker/blob/v0.13.0/docs/compatibility.md#rust-and-json-consumers)
  for changes to public types, receipts and retry handling.
- **Platform support** (#225). ART officially supports Linux and Windows.
  macOS source builds remain possible without routine CI coverage or a
  compatibility guarantee. The prebuilt targets are unchanged.

## Previous releases

Choose a version for its [archived change and upgrade notes](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md).
The release pages include the published assets. See [all releases](https://github.com/illusion-tech/agent-run-tracker/releases)
for earlier versions.

- <a id="0121"></a><a id="highlights-1"></a><a id="upgrading-1"></a>[v0.12.1](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#0121) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.12.1)
- <a id="0120"></a><a id="highlights-2"></a><a id="upgrading-2"></a>[v0.12.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#0120) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.12.0)
- <a id="0110"></a><a id="highlights-3"></a><a id="upgrading-3"></a><a id="known-limits"></a>[v0.11.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#0110) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.11.0)
- <a id="0100"></a><a id="highlights-4"></a><a id="upgrading-4"></a><a id="known-limits-1"></a>[v0.10.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#0100) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.10.0)
- <a id="091"></a><a id="highlights-5"></a><a id="upgrading-5"></a><a id="known-limits-2"></a>[v0.9.1](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#091) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.9.1)
- <a id="080"></a><a id="highlights-6"></a><a id="upgrading-6"></a>[v0.8.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#080) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.8.0)
- <a id="070"></a><a id="highlights-7"></a><a id="upgrading-7"></a>[v0.7.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#070) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.7.0)
- <a id="060"></a><a id="highlights-8"></a><a id="upgrading-8"></a>[v0.6.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#060) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.6.0)
- <a id="052"></a><a id="highlights-9"></a><a id="upgrading-9"></a>[v0.5.2](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#052) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.5.2)
- <a id="051"></a><a id="highlights-10"></a><a id="upgrading-10"></a>[v0.5.1](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#051) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.5.1)
- <a id="050"></a><a id="highlights-11"></a><a id="upgrading-11"></a>[v0.5.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#050) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.5.0)
- <a id="040"></a><a id="highlights-12"></a><a id="upgrading-12"></a>[v0.4.0](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#040) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.4.0)
- <a id="033"></a><a id="highlights-13"></a>[v0.3.3](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/CHANGELOG.md#033) · [Release](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.3.3)
