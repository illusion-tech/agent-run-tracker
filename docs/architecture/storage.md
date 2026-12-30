# Modules and storage

[Architecture](../architecture.md)

Find the crate or module for a change. Separate durable records from the SQLite projection.

## 1. Module Layout

The workspace holds two crates. `agent-run-registry` embeds the
[harness, runtime and model registries](../registry.md) and the public
reference pricelist. It checks data integrity and exact ID matches.
`agent-run-tracker` provides the library in `src/` and the `art` binary.

Records, identity and rules:

| Module | Responsibility |
| --- | --- |
| `schema.rs` | Event contract types: `EventEnvelope`, `EventPayload`, `NormalizedUsage`, `Provenance` and others |
| `run_id.rs` | Generator and strict validator of `run_<26-char lowercase Crockford Base32 ULID>` |
| `identity.rs` | Typed record identities, their canonical encoding and the claims they make |
| `rules.rs` | The record and data-repository rules that the writer and `art validate` share |
| `redaction.rs` | Redaction scanner for public records |
| `work_item.rs` | Work item IDs and the dataset declaration of a data repository |
| `copilot.rs`, `copilot/watch.rs` | Copilot call identity, primary meter and merge of field evidence; private, rebuildable state of the watcher |

Adapters, under `src/adapters/`:

| Module | Responsibility |
| --- | --- |
| `codex.rs`, `codex/` | Codex format detection and CLI event mapping; Desktop event mapping and token accounting |
| `claude_code.rs` | Entry of the Claude Code import: recognizes a session transcript |
| `claude_transcript.rs`, `claude_transcript/` | Claude Code session transcript; its compaction calls and coverage proofs |
| `claude_otlp.rs` | Claude Code OTel log events (OTLP/JSON lines) |
| `claude_events.rs` | Events of a Claude Code cloud session (`list_events` pages) |
| `antigravity.rs` | Antigravity transcript JSONL |
| `mcode.rs` | MiniMax Code session log |
| `zcode.rs` | ZCode session store, read-only |
| `opencode.rs` | OpenCode session store |
| `copilot_otel.rs`, `copilot_session.rs` | Copilot OTel file export; Copilot session journal |
| `preview.rs` | Evidence kept for a preview while records are selected; never part of a record |

Data repository, writes and local state:

| Module | Responsibility |
| --- | --- |
| `layout.rs` | Data-repository layout, dataset keys and section directories |
| `write.rs` | The write transaction: locks, staging, claims, append |
| `write/drafts.rs`, `run_draft.rs` | Verified local release and recovery of unlinked Runs, draft visibility and write protection |
| `fs_atomic.rs` | Atomic file replacement and operating-system file locks |
| `catalog.rs` | Rebuildable local catalog of Run files, claims, anchors and counter streams |
| `validate.rs` | Validator of a whole data repository over the shared rule set |
| `baseline.rs`, `baseline/archives.rs` | Append-only check against a Git baseline commit; links to task archives in that commit |
| `pin.rs` | The ART release pinned in `art-version.json`, compared with this build |
| `publish.rs` | Publication of a work item or Run to the remote of a data repository |
| `config.rs` | User configuration (`~/.config/art/config.json`), producer IDs and the active pointer of a worktree |
| `pending_state.rs` | What the last import of each file and range left pending |
| `deferred.rs` | Records of Runs whose end waits until their session stops |
| `git_dir.rs` | Discovery of the Git directory and `HEAD`, asking Git outside the default rules |
| `commit_oid.rs` | The commit OID that `art run link-commit --oid` records |
| `git_sync.rs` | Mapping of PR commits to the commits that landed on `main` (SHA-1 and SHA-256) |

Projection and reports:

| Module | Responsibility |
| --- | --- |
| `store.rs` | SQLite projection: atomic batches, rebuild and queries |
| `store/measurements.rs`, `store/details.rs` | Projected usage records of a Run; per-Run evidence of a work item |
| `store/breakdown.rs`, `store/breakdown/` | Distribution groups of a work item and Run interval calculations |
| `store/compare.rs`, `store/compare/` | Cohort validation, assignment and coverage |
| `store/links.rs`, `store/links/` | Repair and retry evidence |
| `cache_file.rs`, `cache_layouts.rs` | Ownership of the local SQLite caches; layouts of earlier, unmarked caches |
| `usage.rs` | Usage bounds and the field constraints of each source |
| `counter.rs` | Attribution of cumulative counter growth to readings |
| `coverage.rs` | How the usage records of a work item add up |
| `dedup.rs` | Cumulative and active tool time |
| `model.rs` | Canonical model IDs of reports, from the model registry |
| `pricing.rs` | Cost recomputation from the reference pricelist |

Command line, compiled into the `art` binary only:

| Module | Responsibility |
| --- | --- |
| `main.rs` | Entry point, clap definitions, command handlers and exit codes |
| `describe.rs` | Offline description of the built clap tree, with result and effect metadata on command variants |
| `diagnostic.rs` | Versioned JSON diagnostics, retry guidance and preservation of command-specific receipts |
| `report.rs`, `report/` | Text rendering of reports |
| `task_fields.rs` | [JSON field selection and pagination](../cli/reports.md#select-task-fields) on a single task snapshot |
| `run_end.rs`, `run_restore.rs`, `run_defer.rs` | Ending a Run; restoring an ended Run; deferring and finalizing an end |
| `inspect.rs` | Read-only import preview |
| `locate.rs`, `locate/` | Session lookup in an authorized directory |
| `capabilities.rs`, `capabilities/workflows.rs` | Offline source discovery and workflow requirements by harness, source and evidence version |
| `registry.rs` | Commands over the embedded registries |
| `version.rs` | Build origin, from the facts that `build.rs` records |
| `help.rs`, `i18n.rs`, `i18n/` | Translated help and messages, embedded from `locales/en/` and `locales/zh-CN/` |

## 2. Core Storage Invariant: JSONL Is the Sole Source of Truth

```text
Harness logs / CLI lifecycle
        │
        ▼ (parse + normalize + redaction gate)
data/v1/repos/<repo>/
├── runs/YYYY-MM/<run_id>.jsonl        ◀── Append-only source of truth (Git-tracked)
├── prs/<thousand-bucket>/pr-<n>.json  ◀── PR commit mapping records (Git-tracked)
├── tasks/<thousand-bucket>/task-<n>.json
└── tasks/<thousand-bucket>/links-<n>.json  ◀── Optional verified scopes
        │
        ▼ (idempotent ingestion / `art sync rebuild`)
Local SQLite cache (telemetry.db)      ◀── Derived index only (.gitignore'd, disposable)
```

A **data repository** is a Git repository with this layout. A **dataset** is
one repository key under `data/v1/repos`. It holds the records of one business
repository, the repository that the Runs worked on.

- **Plain files in Git.** All persistent data are append-only JSONL and small
  JSON files. There is no cloud database.
- **Disposable cache.** The SQLite cache (`TelemetryDb`) can be deleted at any
  time. `art sync rebuild` recreates it with identical aggregates.
- **Idempotent records.** Every record carries a globally unique
  `ingest_event_id`. The writer skips an identical replay and refuses a
  different record under the same ID with exit code `2`.

An import writes in three stages:

1. Open the write transaction (section 6.4) and stage the parsed records in
   memory. Staging applies the record rules, redaction included, and checks for
   conflicting records and claims.
2. Persist the producer ID of the source file in `producers.json`.
3. Append the staged records to the Run file.

A producer ID is an opaque `prod_<ulid>`, assigned once per Run, adapter and
source file. `producers.json` lies beside the user configuration and never
enters the data repository. An explicit `--producer-id` is used as given and is
not stored there.

This order makes a failure safe to retry. If the configuration directory is not
writable, the import stops before it writes any JSONL. If the append fails, the
reserved producer ID remains for the retry.
