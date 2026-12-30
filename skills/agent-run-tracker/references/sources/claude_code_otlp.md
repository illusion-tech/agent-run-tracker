# Claude Code OTel logs

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Check the session ID and delivery gaps. Choose one primary source for the session.

`art ingest claude-code-otel` reads `$log`: OTLP JSON lines of the log events
that Claude Code exported through OpenTelemetry, as a local OTLP receiver wrote
them.

Use this source only for a session whose logs were captured from its start.
Choose one source per session: once this source, the
[transcript](claude_code_transcript.md) or the
[session events](claude_code_session_events.md) have written a record of a
session, the others fail with `anchor_source_conflict`.

The file may hold several sessions. Save the ID of this Run's session as
`$session`; only its digest is published. Take `$start` and `$end` as the
[transcript page](claude_code_transcript.md#set-the-bounds) states them. They
select a request by the `event.timestamp` of its `api_request` event, which is
when the request ended, not when it started.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect claude-code-otel \
  --run "$run" --year-month "$month" --file "$log" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```

Check the request bounds of the preview against those event timestamps. The
engine version comes from the event attribute `app.version`. A resource's
`service.version` can be the version of another application.

```sh
art --json --repo "$repo" --data-repo "$data" ingest claude-code-otel \
  --expect-run "$run" --year-month "$month" --file "$log" --source-anchor "$session" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

A tool whose request is not in the file counts in `pending_tools` like any other
pending tool, and `--finalize` never publishes it. Add `--finalize` to both
commands only after the session has ended.

The totals of a Run are always lower bounds, because the file does not prove
that every event arrived. ART adds the coverage gap `otel_delivery_unconfirmed`
itself.
