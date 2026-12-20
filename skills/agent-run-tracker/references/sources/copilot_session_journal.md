# GitHub Copilot session journal

`art ingest copilot-session` reads `$log`: a persisted Copilot `events.jsonl`,
such as `~/.copilot/session-state/<session-id>/events.jsonl`.

The journal is **reconciliation-only**. It verifies an existing OTel primary
and writes zero accounting facts: no request, alias, field refinement, usage
delta or claim. It rejects a journal call that the primary cannot account for,
so it cannot backfill usage that OTel never recorded. Enable OTel before the
session and import the OTel file first; use the journal to check the result.

```sh
art --json ingest inspect copilot-session --file "$log"

art --json ingest copilot-session --file "$log" --run "$run"
```

The probe reads the file you explicitly chose, and parses each line of it
locally as JSON to extract structured metadata for identity and accounting
validation: `session.start`, `session.usage_record`, assistant `apiCallId`
correlation, `session.usage_checkpoint` and
`session.shutdown.usageAccountingWatermarks`. Prompts, assistant content,
tool requests, paths and arbitrary payloads take no part in that accounting
and never reach the diagnostics or the published events.

A `turn_start` or `turn_end` is lifecycle evidence and never a request;
`assistant.message` is a chunk, never a call; `session.usage_checkpoint` and
`session.shutdown` are aggregates and never a per-call delta.
