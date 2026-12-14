# `copilot_otel` (`src/adapters/copilot_otel.rs`, `adapter_version = "copilot-otel-0.1"`)

Reader for the flattened JSON-lines file emitted by
GitHub Copilot 1.0.125's local OpenTelemetry file exporter.

```sh
art --json ingest inspect copilot-otel --file <copilot-otel.jsonl>

art --json ingest copilot-otel --file <copilot-otel.jsonl> --run <RUN_ID>
```

The probe accepts mixed `span` and `metric` records with the default
`service.name = github-copilot` and instrumentation scope `github.copilot`.
Foreign products and other signal types are counted and ignored.

For `chat` spans it verifies presence of:

- source conversation ID;
- trace/span identity;
- `gen_ai.response.id`;
- interaction and service-request correlation;
- requested/resolved model presence without echoing either free-form value;
- input, output, cache and reasoning token fields;
- end time, finish reason, status and error/cancel evidence.

For `execute_tool` spans, explicit ingest requires
`gen_ai.tool.call.id`. `github.copilot.model_call.span_id` and
`github.copilot.model_call.response_id`, when present, must name the same
canonical request; a tool's parent span alone never creates that relation.
Tool terminal state is operation-specific: end time plus `process.exit.code`,
structured error/cancel evidence or tool span status is evaluated without
requiring a model finish reason.

The output is a sanitized cardinality report. Raw IDs, prompt/response content,
tool arguments/results, paths and raw attribute maps are not printed. Content
attributes are counted so a capture-enabled file is visible as a policy
violation candidate.

Inspect remains read-only. Explicit ingest accepts one complete source session,
requires `--run`, rejects content capture, writes the session's OTel primary
registration atomically, and claims one root `invoke_agent` unit per trace.
`chat` spans become immutable canonical requests. Journal data remains
reconciliation-only. Phase 0's sanitized 1.0.125 fixture is under
`tests/fixtures/copilot-cli-1.0.125/`.
