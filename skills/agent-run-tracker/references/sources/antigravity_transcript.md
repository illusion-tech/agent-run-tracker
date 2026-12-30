# Antigravity transcript JSONL

`art ingest antigravity` reads `$log`: the transcript of one conversation,
`<app-data-dir>/brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl`
or `transcript.jsonl`. Pass a transcript that was copied elsewhere with
`--source-anchor "$conversation"`; only the digest of the ID is published. A
subagent writes a transcript of its own.

For T3 Code Desktop follow the [hosted procedure](../ingestion.md#hosted-t3-requests).
For [host pages or a v5 timeline](../ingestion.md#collect-a-t3-task-across-engines)
keep the original path, confirm the session and use unique matching tool
IDs or independent step witnesses. Without the transcript leave the
launch unmeasured. For earlier versions use verified planner positions
and creation times. Version 2 can retain pending tool attempts.

For ACP receipts look in the T3 provider's Antigravity data directory
for `brain/` and `log/`. With `--pages`, bind the full transcript and
the server log separately, for example with `--source ag "$transcript"`
and `--source server "$log"`. Use `"source":"ag","acpLog":"server"` in
the binding. Check that mapped message steps, tool IDs and ACP responses
belong to the same user input. Each launch needs a distinct send.
Recheck the original interval when a fuller transcript reveals another
input or a repeated response ID. A changed log requires a fresh preview.

The commands below apply to the direct surface.

Set `$first` and `$last` to the `step_index` of the first and the last
`PLANNER_RESPONSE` of this Run. Both ends are inclusive, and the tool calls of a
response follow it. To select by the creation time of the responses, use
`--since-ms "$start" --until-ms "$end"` in both commands instead. The ranges of
two Runs must not overlap.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect antigravity \
  --run "$run" --year-month "$month" --file "$log" --from-step "$first" --to-step "$last"
```

Compare `range.first_step` and `range.last_step` with the saved steps. While the
transcript grows, a last response without all its tool results is deferred, so
`range.last_step` can be lower than `$last`. The transcript names no engine
version.

```sh
art --json --repo "$repo" --data-repo "$data" ingest antigravity \
  --run "$run" --year-month "$month" --file "$log" --from-step "$first" --to-step "$last" \
  --expect-selection "$selection"
```

Import the same range again to collect a deferred response. Add `--finalize` to
both commands only after the session has ended.
