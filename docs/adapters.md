# Harness Adapter Guide

Choose a reader by **what produced the records**. One harness can emit
several formats. Use the [source table](#sources) for direct collection
or [hosted collection](#hosting-a-native-engine) for a T3 task.

1. Check [capabilities](cli/discovery.md) for the actual harness and runtime.
2. Read the matching source contract for its unit, bounds and refusal cases.
3. [Preview](cli/preview.md) the authorized input before writing.
   A successful preview alone cannot establish complete coverage.

Each adapter produces redacted schema v3 records with its own version.
For new readers, follow the [contributor checklist](sources/adding-a-source.md).
For hosted Codex and Antigravity, [backfill receipts](cli/runs.md#verify-a-t3-backfill)
bind native positions to physical lines in the reviewed source.

## Sources

| Source | Adapter version | Reads | Command | Selects a Run by |
| --- | --- | --- | --- | --- |
| [`codex_cli_jsonl`](sources/codex_cli_jsonl.md) | `codex-jsonl-0.3` | Codex CLI event logs: `turn.completed` and item events | `art ingest codex` | the whole log; `--execution-id` names the execution |
| [`codex_desktop_jsonl`](sources/codex_desktop_jsonl.md) | `codex-desktop-0.1` | Codex Desktop session logs | `art ingest codex` | `--from-ordinal` / `--to-ordinal` |
| [`codex_desktop_jsonl` tool evidence](sources/codex_desktop_jsonl.md#pending-tools-and-the-last-line) | `codex-desktop-tools-1` | Direct tools with a stable native call ID | `art ingest codex` | Ordinal of the original call |
| [`claude_code_transcript`](sources/claude_code_transcript.md) | `claude-code-transcript-0.1` | Claude Code session transcripts and their subagent files | `art ingest claude-code` | `--since-ms` / `--until-ms` by the start of each request |
| [`claude_code_transcript` compactions](sources/claude_code_transcript.md#compaction-calls) | `claude-code-transcript-0.2` | Claude Code `subagents/model-calls/calls.jsonl.record` | `art ingest claude-code` | `--since-ms` / `--until-ms` by `sent` time |
| [`claude_code_otlp`](sources/claude_code_otlp.md) | `claude-code-otlp-0.1` | The log events that Claude Code exports through OpenTelemetry, as OTLP/JSON lines | `art ingest claude-code-otel` | `--since-ms` / `--until-ms` by the time of each request |
| [`claude_code_session_events`](sources/claude_code_session_events.md) | `claude-code-session-events-0.1` | The events of a Claude Code cloud session, such as a Claude project thread, as `list_events` pages | `art ingest claude-code-events` | `--since-ms` / `--until-ms` by the start of each turn |
| [`copilot_otel`](sources/copilot_otel.md) | `copilot-otel-0.1` | The JSON-lines file of the local OpenTelemetry file exporter of GitHub Copilot CLI and App | `art ingest copilot-otel` | the whole session; `--session` names it in a file of several |
| [`copilot_session_journal`](sources/copilot_session_journal.md) | `copilot-session-0.1` | The usage records of a GitHub Copilot session journal, `events.jsonl` | `art ingest copilot-session` | the whole journal; writes no record |
| [`antigravity_transcript`](sources/antigravity_transcript.md) | `antigravity-transcript-0.2` | Google Antigravity local transcripts | `art ingest antigravity` | `--from-step` / `--to-step`, or `--since-ms` / `--until-ms` |
| [`minimax_code_session_jsonl`](sources/minimax_code_session_jsonl.md) | `minimax-code-session-0.3` | MiniMax Code session logs | `art ingest mcode` | `--since-ms` / `--until-ms` by the creation time of each request |
| [`zcode_session_store`](sources/zcode_session_store.md) | `zcode-session-store-0.1` | The usage tables of the ZCode session store, `db.sqlite` | `art ingest zcode` | `--since-ms` / `--until-ms` by the start of each turn |
| [`opencode_session_store`](sources/opencode_session_store.md) | `opencode-session-store-0.1` | The sessions, messages and parts of the OpenCode session store, `opencode.db` | `art ingest opencode` | `--from-seq` / `--to-seq` by the `seq` of each message |

Two kinds of records carry a version of their own: the coverage proofs of a
Claude Code transcript import (`claude-code-transcript-0.3`) and the usage
projections of Codex Desktop (`codex-desktop-0.4`).

`art ingest inspect` takes the name and the options of an import command and
previews that import without writing. The two Copilot sources differ: their
import commands require `--run`, and their previews report diagnostics of the
whole file instead of the records that an import would write.

`tests/source_pages.rs` checks this page against the code: every source under
`src/adapters` has a page whose title states its adapter version, and the table
above lists it with that version.

## Hosting a native engine

T3 Code Desktop is the entry point. The engine determines which native
log to supply. Check each engine used in the task, for example with
`art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex`.
This reads no logs. T3 requires explicitly selected files and offers no
directory discovery.

Use [workflow discovery](cli/discovery.md#check-a-workflow-offline) to
distinguish a native child from a host delegate or an engine switch.
For host delegation, query the child engine. For a switch, query each
engine separately. Match the evidence version on the same workflow row.
Only a direct Claude Code transcript import can qualify for `run defer`.

| Runtime ID | File for [`art ingest t3`](cli/t3.md#collect-a-t3-task-across-engines) | Other supported selections |
| --- | --- | --- |
| `openai/codex` | Native session JSONL and matching T3 activity | [One root turn](cli/t3.md#select-a-codex-turn-from-t3) or a [verified launch](cli/launches.md#import-a-verified-launch) |
| `anthropic/claude-code` | Main session transcript and, with separate authorization, the compaction log | Use the timeline even for one segment. Import a [delegated thread](cli/t3.md#delegated-claude-code-threads) on its own Run. |
| `google/antigravity` | Planner transcript and, when needed, the full transcript and [ACP server log](sources/antigravity_transcript.md#steps) | [Verified launch](cli/launches.md#import-a-verified-launch) |

Check `sources[].timeline.schema_version = 5` for all three. For Claude
Code check `timeline.delegation` and `timeline.compaction_file_index` before
using those options. For Antigravity with ACP receipts also check
`timeline.acp_log_index`. Timeline and launch
versions describe the private inputs. Public records use schema v3.
When `timeline.pages.schema_version = 1` is present, use
[`ingest t3 --pages --plan`](cli/t3.md#plan-from-host-pages) to
check the task interval and required Runs before registration.

For [guarded imports](cli/t3.md#guarded-t3-imports), read
`sources[].guarded_import`. Codex supports launch versions 1, 3 and 4.
Antigravity supports 1 and 2. Codex turn selection needs `turn_evidence`.
For [command completions after the turn](sources/codex_desktop_jsonl.md#late-command-completions),
check `turn_evidence.late_command_completion`.
Check `sampling_versions`, `history_versions` and `code_mode.runtime_version`
independently. Mixed tool ranges require `native_tools = "scoped_attempts"`.
Cross-source tool matching needs `desktop_call = "codex-desktop-tools-1"`.
For a Codex child with [copied parent records](sources/codex_desktop_jsonl.md#inherited-native-child-history),
check `native_child_history` and supply an independent version 1 delegation.

When the launch proves the native scope but the acting agent is unresolved,
use the explicit `unassigned` path described in the guarded import contract.
An agent can be [resolved later](cli/members.md#member-attribution-and-corrections).
The original adapter still owns the native key and all late results.
A changed task assignment does not authorize a second import.

The separate [evidence reader](cli/evidence.md#independent-request-evidence)
can attach an independent inventory, a matched OpenAI response,
[tool attempts and retry edges](cli/evidence.md#request-outcomes-and-retries),
[assignment corrections](cli/members.md#member-attribution-and-corrections)
or [work results](cli/members.md#work-results-and-handoffs) to verified work. It has no locator, network access or ability to
create requests. The launch evidence file binds a selection and cannot
serve as its own complete inventory. For Antigravity, accept an independently
matched [Gemini response](sources/antigravity_transcript.md#provider-model-evidence)
as evidence for one step. The native planner label alone remains unverified.

A direct Codex CLI Run can opt into [process metering](cli/meter.md#verified-codex-process-metering)
when the source advertises `process_meter`. A verified rollout can
supply detail for the same process. This does not add a general Desktop
reader to the CLI surface.

## Rules for every source

- [Range import](sources/ranges.md): the bounds, the unit and its start point,
  pending units, collecting a range again, and which Run owns a record.
- [Identity mapping](sources/identity.md): the source anchor, the record
  identity and the counter identity of each source.
- [Adding a source](sources/adding-a-source.md): what to change in the code, the
  tests and these pages when a source is added.
