# MiniMax Code session log

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Keep the manifest beside the messages file. Verify the requested time window and inspect unfinished lines.

`art ingest mcode` reads `$log`: the log of one MiniMax Code session,
`<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<session>/messages.jsonl`.

For `minimax/minimax-code/desktop`, [locate the session](../locating.md) only
within the authorized `v2/sessions` root. The sibling `manifest.json` must
confirm the session ID; if it is missing or broken, verify the session by hand.
With `--source-anchor`, ART also checks an ID against the manifest. It does not
publish the ID.

Within the same Run, stable response and tool IDs deduplicate replays even
after compaction or a fork. They cannot prove ownership across Runs.
For a separate Run, exclude inherited records before importing. Importing
the entire fork can claim an unrecorded parent request or fail with
`record_owned_by_other_run` if another Run already owns it. If you cannot
verify a range containing only this Run's work, skip the import and keep
the gap.

Set `$start` and `$end` to the creation times, `message.timestamp`, of the first
and the last request of this Run. Both ends are inclusive. The tool calls that a
request announced follow it, even when their results are later.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect mcode \
  --run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end"
```

| Field | Check |
| --- | --- |
| `identity.source` | Must be `minimax_code_session_jsonl` |
| `identity.observed_models` | `MiniMax-M4`, for example, resolves to `minimax/MiniMax-M4` |
| `identity.harness_version` | Always null, because the log does not name the engine version. Leave out `--harness-version` at `art run start` without other evidence. |
| `range.first_request_at_ms`, `range.last_request_at_ms` | Must match the verified boundary of the task |
| `pending_tools` | Calls without a result, which are not published |
| `incomplete_tail` | `true` while the last line is being written. Preview again when it is complete. |

```sh
art --json --repo "$repo" --data-repo "$data" ingest mcode \
  --expect-run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

Review the same range again when pending calls have ended and confirm its
new [selection](../ingestion.md#inspect-before-writing). Add `--finalize` to
both commands only after the session has ended.

The totals of a Run are always lower bounds, because the log does not hold every
call of the process. ART adds the coverage gap `transcript_unrecorded_calls`
itself.
