# GitHub Copilot OTel logs

`art ingest copilot-otel` reads `$log`: the flattened JSON-lines file that
GitHub Copilot's local OpenTelemetry file exporter wrote, holding `span` and
`metric` records.

Enable OTel before the session starts, for the CLI with
`COPILOT_OTEL_ENABLED=true`, `COPILOT_OTEL_EXPORTER_TYPE=file` and
`COPILOT_OTEL_FILE_EXPORTER_PATH`, and for the App in its telemetry settings.
Keep `OTEL_INSTRUMENTATION_GENAI_CAPTURE_CONTENT=NO_CONTENT`; a file that
carries prompt or response content is refused.

The App writes one append-only file across its lifetime, so it accumulates
sessions. The reader registers exactly one source session per import, so pass
`--session` with the `gen_ai.conversation.id` of the session you are
accounting. Without it a multi-session file is rejected.

`art ingest inspect copilot-otel` takes no `--session`. Its statistics
describe the whole file it read, so on a multi-session App file they are not
the preview of the session a later `--session` import accounts. Use the
unscoped probe to observe the file, and select the session at import time.

```sh
art --json ingest inspect copilot-otel --file "$log"

art --json ingest copilot-otel --file "$log" --run "$run" --session "$session"
```

The probe reports the observed request and tool counts, pending spans and
redaction violations. Check `pending` before importing: a root `invoke_agent`
span is exported only when the invocation ends, so a file captured
mid-session holds calls whose trace has no root yet, and those stay pending.

A journal file is not a substitute: `ingest copilot-session` reconciles an
existing OTel primary and never accounts a call on its own. Choose the OTel
file as the source of accounting facts.
