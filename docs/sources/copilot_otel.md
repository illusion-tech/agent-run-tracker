# `copilot_otel` (`src/adapters/copilot_otel.rs`, `adapter_version = "copilot-otel-probe-0.1"`)

Phase 0 inspect-only reader for the flattened JSON-lines file emitted by
GitHub Copilot 1.0.125's local OpenTelemetry file exporter.

```sh
art --json ingest inspect copilot-otel --file <copilot-otel.jsonl>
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

The output is a sanitized cardinality report. Raw IDs, prompt/response content,
tool arguments/results, paths and raw attribute maps are not printed. Content
attributes are counted so a capture-enabled file is visible as a policy
violation candidate.

This capability is inspect-only. It does not create an `EventEnvelope`,
canonical request, primary-meter registration, ownership claim or ART usage.
Phase 0's sanitized 1.0.125 fixture is under
`tests/fixtures/copilot-cli-1.0.125/`.
