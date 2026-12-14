# Antigravity transcript JSONL

`art ingest antigravity` reads an Antigravity transcript JSONL. Select
request groups using the step or timestamp bounds recorded for this run.

For Antigravity, use the same inclusive range for both commands.

```sh
art --json ingest inspect antigravity --file "$log" --from-step "$first" --to-step "$last"
```

Check `range.first_step` and `range.last_step` against the saved planner
steps. The request times describe those responses. A deferred response
can leave the last selected step earlier than the requested end.
After verifying the active Run, import that range.

```sh
art --json ingest antigravity --file "$log" --from-step "$first" --to-step "$last"
```

Alternatively use `--since-ms "$start" --until-ms "$end"` for inclusive
millisecond bounds. Keep adjacent runs disjoint. While a transcript grows,
leave pending tool results deferred. Add `--finalize` to both commands only
after the source session has ended.
