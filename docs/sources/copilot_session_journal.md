# `copilot_session_journal` (`src/adapters/copilot_session.rs`, `adapter_version = "copilot-session-0.1"`)

[Source index](../adapters.md#sources) · [Collection steps](../../skills/agent-run-tracker/references/sources/copilot_session_journal.md) · [Identity](identity.md)

**Copilot journal** · One journal paired with previously imported OpenTelemetry records. Only reconciles existing calls. It writes zero events and cannot supply missing tokens.

Reads the journal that GitHub Copilot persists for a session, `events.jsonl`,
and checks it against the records that [`copilot_otel`](copilot_otel.md)
imported. It writes no record, so it adds no request, usage or claim.

## Input

The caller names one journal file, such as
`~/.copilot/session-state/<session-id>/events.jsonl`. The reader never searches
the `session-state` directory and never infers a Run or a work item from a path
or from the active session.

A journal is a container of evidence. The session that made a call is the
`sourceSessionId` of its usage record, and the source anchor is the digest of
that ID. A subagent's record that was forwarded into its parent's journal
therefore belongs to the subagent's session. `source_session_mismatches` counts
usage records whose session is not the one that `session.start` names. A
mismatch is not an error.

## Events read

| Event | What is read |
| --- | --- |
| `session.start` | `data.sessionId`, the container |
| `session.usage_record` | The [accounting record](#usage-records) of one call |
| `assistant.message` | `data.apiCallId`, `data.chunkIndex` and `data.chunkCount` |
| `subagent.*` | `data.agentId` and `data.agentName`, to count distinct agents |
| `session.usage_checkpoint` | Counted |
| `session.shutdown` | Counted, with the number of keys in `data.usageAccountingWatermarks` |
| Names that contain `abort` or `cancel`, `resume` or `fork`, `compact` or `rewind` | Counted as `aborted_events`, `resumed_events` and `compaction_events` |

An event with a top-level `occurredAt` was copied from another session and is
counted in `forwarded_events`. All other content, such as prompts, messages,
tool requests, system messages and paths, reaches no diagnostic.

Only a usage record stands for a call. A turn event is lifecycle evidence, an
`assistant.message` can be one of several chunks of a call, and a checkpoint or
a shutdown holds session totals.

## Usage records

Each `session.usage_record` must state the first three fields, or the file is
refused.

| Field under `data` | Use |
| --- | --- |
| `usage.accounting.sourceSessionId` | The session of the call |
| `usage.accounting.usageId` | The identity of the call in that session |
| `usage.accounting.sequence` | Its position; the values of a session must run from 1 without a gap |
| `apiCallIdFromUsageId` | Must be `true`: the journal states that `usageId` is the API call ID |
| `usage.inputTokens`, `usage.outputTokens`, `usage.cacheReadTokens`, `usage.cacheWriteTokens`, `usage.reasoningTokens` | Compared with the imported request |

In Copilot CLI 1.0.125 the same identifier appears as `gen_ai.response.id` in
the OTel file, as `usageId` in the journal and as `apiCallId` in the assistant
message. The check rests on this identity. A message ID, an event ID, an
interaction ID, a timestamp or equal token counts never match a call.

## Reconciliation

`art ingest copilot-session` works in this order:

1. It reads the target Run and every record of the same session in the data
   repository.
2. It requires that OTel is registered as the meter of the session.
3. It finds the imported request of each journal call by its response ID.
4. It compares the five token fields. A field that only one side states is not a
   conflict.

The result has `events_written: 0` and the object `reconciliation`:

| Field | Meaning |
| --- | --- |
| `source_anchor` | The anchor of the session |
| `journal_calls`, `matched_primary_calls` | Journal calls, all of which matched |
| `primary_calls_without_usage` | Imported requests without a usage record in the journal |

Success shows that the imported records hold every call of this journal and
contradict none of its token counts. It does not remove
`otel_delivery_unconfirmed` from the records, and the journal cannot add a call
that the OTel file misses.

| Code | Cause |
| --- | --- |
| `invalid_copilot_session_json` | A line is not JSON |
| `copilot_missing_usage_record` | The journal has no usage record |
| `copilot_multiple_source_sessions` | The usage records name several sessions |
| `copilot_usage_sequence_gap` | `sequence` has a gap |
| `copilot_unverified_usage_identity` | A record does not state `apiCallIdFromUsageId: true` |
| `copilot_primary_missing` | The session has no imported OTel records |
| `copilot_primary_conflict` | The data repository holds different registrations of the session |
| `copilot_secondary_primary_mismatch` | The registered meter is not OTel |
| `copilot_secondary_unmatched_call` | A journal call has no imported request |
| `copilot_reconciliation_field_conflict` | Both sides state a token field with different values |

## Inspect

`art ingest inspect copilot-session` needs no Run and compares nothing. It
reports the counts of the file in the object `phase0_copilot_session`. The
fields that decide whether the file can be reconciled are:

| Field | Requirement |
| --- | --- |
| `usage_records` | At least 1 |
| `source_sessions` | 1 |
| `usage_sequences_complete` | `true` |

Inspect does not report whether every record states
`apiCallIdFromUsageId: true`.

`matched_api_call_ids`, `unmatched_usage_ids` and `unmatched_api_call_ids`
compare the usage records with the assistant messages of the same file. They
decide nothing. `chunked_messages`, `api_calls_with_multiple_messages` and
`max_messages_per_api_call` show how messages split over calls.
