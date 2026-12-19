# `copilot_session_journal` (`src/adapters/copilot_session.rs`, `adapter_version = "copilot-session-0.1"`)

Reader for a persisted Copilot `events.jsonl`.

```sh
art --json ingest inspect copilot-session --file <events.jsonl>

art --json ingest copilot-session --file <events.jsonl> --run <RUN_ID>
```

The probe reads only structured metadata needed to validate identity and
accounting:

- `session.start` version and journal container;
- `session.usage_record.accounting.sourceSessionId`, `sequence` and `usageId`;
- assistant `apiCallId` correlation;
- `session.usage_checkpoint`;
- `session.shutdown.usageAccountingWatermarks`.

Prompt, transformed prompt, assistant content, tool requests, system messages,
paths and arbitrary event payloads are not included in diagnostics.

For Copilot CLI 1.0.125, the real-sample and sanitized fixture both show the
same identifier across OTel `gen_ai.response.id`, journal accounting `usageId`
and assistant `apiCallId`. This is generation evidence, not a permission to use
message/event ID as a call identity in another generation.

Inspect is read-only. The ingest command is reconciliation-only: it requires an
existing Run, loads public Copilot facts from that Run and the other Run files of
the same source anchor, verifies an OTel primary, and rejects a journal call that
the primary cannot account for. It does not write a request, alias, field
refinement, usage delta or claim.

## Input boundary

The reader accepts one session event file the user chose explicitly, such as
`~/.copilot/session-state/<session-id>/events.jsonl`. It never scans the
`session-state` root and picks a session, never guesses a work item from a
directory name, never infers a Run from an active session, and never reads a
session the user did not authorize.

It also separates three concepts that are easy to conflate: the **source
session** that produced the call or usage and decides the anchor, the
**evidence container** that the reader happened to read, and the **parent
invocation** that owns forwarded child evidence. A forwarded subagent record is
keyed by the child session, never by the parent container. While Phase 0 cannot
prove the forwarding combination, that pairing stays inspect/pending and is
never accounted.

## Events read

| Event | Use |
| --- | --- |
| `session.start` / `session.resume` | runtime, session and model evidence |
| `assistant.turn_start` / `turn_end` | turn lifecycle and call correlation; not a request count |
| `assistant.message` | message ID, tool requests, optional output tokens |
| `tool.execution_complete` | tool call ID and terminal state |
| `session.usage_record` | per-call tokens and accounting identity |
| `session.compaction_complete` | compaction request usage |
| `subagent.started` / `completed` | subagent hierarchy |
| `session.usage_checkpoint` | cumulative accounting checkpoint |
| `session.shutdown` | session, model and agent totals |
| `session.task_complete` | best-effort task diagnostic |

A `turn_start` or `turn_end` is lifecycle evidence and never a request.
`assistant.message` is a chunk, never a call. `session.usage_checkpoint` and
`session.shutdown` are aggregates and never a per-call delta.

## `session.usage_record`

The current runtime persists a per-call usage record. Once a journal generation
is proven by a fixture, `usage.accounting.usageId` becomes the accounting
identity, but only together with its namespace and source session scope:

```text
usage.accounting.sourceSessionId
usage.accounting.sequence
usage.apiCallId
```

An `assistant.message` joins the record only when the generation proves
`apiCallId` is the same identity; two nearby timestamps or token tuples never
create a join.

The adapter contract states the minimum supported version, the required and
optional fields, that the same usage ID with different content fails, how a
sequence gap is explained, how an interrupted call declares coverage, how the
source session maps to the evidence container, and how a failed call with
dispatch evidence but no usage counts as one request.

## Identifier roles

There is no semantic-free "preferred ID" list. Each identifier has one role:

| Evidence | Role |
| --- | --- |
| `accounting.sourceSessionId + usageId` | verified accounting identity for a journal generation |
| verified `apiCallId` | strong call ID across message chunks and call evidence |
| `traceId + spanId` | OTel span observation; a call key only while OTel is the primary |
| `logicalRequestId + attemptIndex/retryIndex` | retry and attempt grouping, not automatically a billed call |
| `interactionId` | interaction grouping, validation only |
| `messageId` / event ID | message or event identity, never an API call by itself |
| provider response ID | a call alias only after the generation verifies it |

One interaction can hold several calls and one call can hold several assistant
message chunks, so neither an interaction ID nor a message ID generates a
request on its own. A proven API call attempt still counts as one request when
its usage is missing, with the usage fields unknown or lower bound.

Tool identity prefers a verified `toolCallId`. An event ID is a source-local
fallback only when the source generation proves it names exactly one tool
execution; it never carries a cross-channel alias. Every public
`ingest_event_id` is produced through `RecordKey`, never formatted by hand in an
adapter.

## Coverage

| Situation | Handling |
| --- | --- |
| `turn_start` without usage | `missing_usage` |
| a model call killed or crashed mid-flight | `interrupted_usage` |
| an active session without shutdown | not every selected unit is incomplete; never `--finalize` a whole active source, judge coverage per selected unit |
| only a cumulative checkpoint | `session_total_only` |
| a shared session that started mid-Run | `uncertain_run_boundary` |
| a tool with start but no completion | pending; after finalize, `unknown` or a declared gap |
| an unrecognized runtime generation | refusal or explicit `unknown` |

Session totals never back-derive one Run's usage unless the Run boundary matches
the session start and shutdown exactly.

## Terminal state

Structured terminal evidence decides the state: a usage record or an assistant
final completion, a completed tool execution, a structured abort or cancel, or
a session error context. A free-form error message, summary or `task_complete`
text never decides a state on its own.
