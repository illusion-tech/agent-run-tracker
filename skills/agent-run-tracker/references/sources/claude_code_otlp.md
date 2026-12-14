# Claude Code OTel logs

`art ingest claude-code-otel` reads `$log`: OTLP JSON lines of the log
events that Claude Code exported through OpenTelemetry, as a local OTLP
receiver wrote them.

A Claude Code session whose OTel logs were captured from its start can be
imported from them instead of its transcript, with `ingest claude-code-otel`
and the same bounds; the file may hold several sessions, so pass the session
ID with `--source-anchor`. Choose one source per session: once either source
has written a record of a session, the other fails with
`anchor_source_conflict`. A tool whose request has not arrived counts in
`pending_tools` like any other, and `--finalize` never publishes it.

Save that ID as `$session`; only its digest is published. Take `$start` and
`$end` as the [transcript page](claude_code_transcript.md) states them. The
bounds select a request by the `event.timestamp` of its `api_request` event.

```sh
art --json ingest inspect claude-code-otel --file "$log" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```

Check the preview's request bounds against those event timestamps.
The engine evidence comes from `app.version`. A resource's
`service.version` can identify a different application.

```sh
art --json ingest claude-code-otel --file "$log" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```
