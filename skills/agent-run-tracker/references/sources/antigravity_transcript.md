# Antigravity transcript JSONL

`art ingest antigravity` reads `$log`: the transcript of one conversation,
`<app-data-dir>/brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl`
or `transcript.jsonl`. Pass a transcript that was copied elsewhere with
`--source-anchor "$conversation"`; only the digest of the ID is published. A
subagent writes a transcript of its own.

Set `$first` and `$last` to the `step_index` of the first and the last
`PLANNER_RESPONSE` of this Run. Both ends are inclusive, and the tool calls of a
response follow it. To select by the creation time of the responses, use
`--since-ms "$start" --until-ms "$end"` in both commands instead. The ranges of
two Runs must not overlap.

```sh
art --json ingest inspect antigravity --file "$log" --from-step "$first" --to-step "$last"
```

Compare `range.first_step` and `range.last_step` with the saved steps. While the
transcript grows, a last response without all its tool results is deferred, so
`range.last_step` can be lower than `$last`. The transcript names no engine
version.

```sh
art --json ingest antigravity --file "$log" --from-step "$first" --to-step "$last"
```

Import the same range again to collect a deferred response. Add `--finalize` to
both commands only after the session has ended.
