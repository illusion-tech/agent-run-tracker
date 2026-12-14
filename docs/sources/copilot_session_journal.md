# `copilot_session_journal` (`src/adapters/copilot_session.rs`, `adapter_version = "copilot-session-probe-0.1"`)

Phase 0 inspect-only reader for a persisted Copilot `events.jsonl`.

```sh
art --json ingest inspect copilot-session --file <events.jsonl>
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

This capability is inspect-only. It does not select a primary meter, publish an
ART request or claim Run ownership. The canonical identity, merge and coverage
rules are defined in `docs/copilot-call-contract.md`.
