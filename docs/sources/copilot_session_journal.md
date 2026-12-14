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
refinement, usage delta or claim. The canonical identity, merge and coverage
rules are defined in `docs/copilot-call-contract.md`.
