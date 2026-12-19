# Harness Adapter Guide

Versioned adapters translate raw harness logs or telemetry streams into normalized, redacted `schema_version = 3` `EventEnvelope` records (see architecture section 6).

Each source has a page of its own, named after its source ID. This page
lists the sources and points to the rules that hold for every source; the
command reference is
[Log Ingestion in the CLI design](cli-design.md#log-ingestion-art-ingest).

## Sources

| Source | Adapter version | Reads | Command | Selects a Run by |
| --- | --- | --- | --- | --- |
| [`codex_cli_jsonl`](sources/codex_cli_jsonl.md) | `codex-jsonl-0.3` | Codex CLI event logs: `turn.completed` and item events | `art ingest codex` | no range; `--execution-id` names the execution |
| [`codex_desktop_jsonl`](sources/codex_desktop_jsonl.md) | `codex-desktop-0.1` | Codex Desktop session logs | `art ingest codex` | `--from-ordinal` / `--to-ordinal` |
| [`claude_code_transcript`](sources/claude_code_transcript.md) | `claude-code-transcript-0.1` | Claude Code session transcripts and their subagent files | `art ingest claude-code` | `--since-ms` / `--until-ms` by the start of each request |
| [`claude_code_transcript` compactions](sources/claude_code_transcript.md#compaction-calls) | `claude-code-transcript-0.2` | Claude Code `subagents/model-calls/calls.jsonl.record` | `art ingest claude-code` | `--since-ms` / `--until-ms` by `sent` time |
| [`claude_code_otlp`](sources/claude_code_otlp.md) | `claude-code-otlp-0.1` | The log events that Claude Code exports through OpenTelemetry, as OTLP/JSON lines | `art ingest claude-code-otel` | `--since-ms` / `--until-ms` by the time of each request |
| [`antigravity_transcript`](sources/antigravity_transcript.md) | `antigravity-transcript-0.2` | Google Antigravity local transcripts | `art ingest antigravity` | `--from-step` / `--to-step`, or `--since-ms` / `--until-ms` |
| [`minimax_code_session_jsonl`](sources/minimax_code_session_jsonl.md) | `minimax-code-session-0.3` | MiniMax Code session logs | `art ingest mcode` | `--since-ms` / `--until-ms` by the creation time of each request |
| [`zcode_session_store`](sources/zcode_session_store.md) | `zcode-session-store-0.1` | The usage tables of the ZCode session store, `db.sqlite` | `art ingest zcode` | `--since-ms` / `--until-ms` by the start of each turn |
| [`opencode_session_store`](sources/opencode_session_store.md) | `opencode-session-store-0.1` | The sessions, messages and parts of the OpenCode session store, `opencode.db` | `art ingest opencode` | `--from-seq` / `--to-seq` by the `seq` of each message |
| [`copilot_otel`](sources/copilot_otel.md) | `copilot-otel-0.1` | Copilot local OTel file-exporter calls and invocation ownership, for the CLI 1.0.125 and App 1.0.126-4 generations | `art ingest copilot-otel` | full file, one source session, explicit `--run` |
| [`copilot_session_journal`](sources/copilot_session_journal.md) | `copilot-session-0.1` | Copilot persisted usage/accounting reconciliation | `art ingest copilot-session --run <RUN>` | full journal, OTel-primary reconciliation only |
| [`copilot_cloud_task`](sources/copilot_cloud_task.md) | `copilot-cloud-0.1` | Agent Tasks API per-session raw billing units | `art copilot cloud --file <json>` (report-only) | full response; no ART events |

`art ingest inspect` takes the same command and options and previews an
import without writing. `tests/source_pages.rs` checks the table against
the code: every source under `src/adapters` has its page, the title of the
page states the adapter version of the code, and the table names the
source with that version.

`copilot-otel` emits canonical accounting records only during explicit ingest
with `--run`; its inspect command remains read-only. The session journal reader
is still a Phase 0 probe and never produces accounting records by itself.

## Rules that hold for every source

- [Range import](sources/ranges.md): the bounds, the unit and its start
  point, pending units, collecting a range again, and which Run owns a
  record.
- [Identity mapping](sources/identity.md): the source anchor, the record
  identity and the counter identity of each source.
- [Adding a source](sources/adding-a-source.md): what to change in the code,
  the tests and these pages when a source is added.
