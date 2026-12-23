# Claude Code session events

`art ingest claude-code-events` reads `$events`: a file with the events of a
Claude Code cloud session, such as the thread of a Claude project. Use it when
the session runs in the cloud and leaves no transcript on the disk of its
machine. The harness is `anthropic/claude-code/web`.

The unit is a turn: one prompt and everything done for it. A turn states its
usage only once it has ended, so the turn in which you run the import is always
left out. Collect it in the next turn of the session.

## Save the events

Read the session with the tool `list_events` of the `claude-code-remote` server.
If the session has no such tool, there is no reader: end the Run with
`unsupported_harness_adapter`.

1. Call it with the ID of the session and `limit: 100`, and without `kinds`, so
   that a page is large enough for the harness to save it to a file instead of
   returning it inline. The result names that file.
2. Call it again with `before_id` set to the `first_id` of the page, until the
   pages reach back to a `result` event before the first turn of this Run.
   Follow the cursor from page to page and leave none out.
3. Join the saved files into `$events` with a shell command, in any order. Never
   retype or edit a page: the numbers must not pass through a model. If a page
   came back inline, read it again with another cursor so that it is larger.

The file holds the whole conversation. Keep it in a private directory of the
machine outside every repository, never commit, upload or quote it, and delete
it and the saved pages after the import.

## Import

```sh
art --json ingest inspect claude-code-events --file "$events"
```

`turn_starts_ms` lists the starts of the ended turns. Set `$start` to the last
one at or before the `started_at_ms` of the Run. If the Run began in the turn
that is still open, set `$start` to the last value of the list plus 1. Leave
out `--until-ms` while the Run is active. For a Run that has ended, set `$end`
to the last start at or before its end, and add `--until-ms "$end"` to both
commands.

```sh
art --json ingest inspect claude-code-events --file "$events" --since-ms "$start"
art --json ingest claude-code-events --file "$events" --since-ms "$start"
```

| Field | Check |
| --- | --- |
| `range.first_turn_at_ms`, `range.last_turn_at_ms` | Must be starts of turns of this Run |
| `pending_requests`, `pending_tail_only` | The open turn. Nothing else can be pending. |
| `unmatched_turns` | Must be `0`. Otherwise a page is missing: read the pages again. |
| `unreconciled_turns` | Turns with usage that nothing in the file explains. Only what the turn states itself is recorded. Check for a missing page. |
| `auxiliary_totals` | Usage of models that served no request of the agent, such as the summary of a fetched page. It is left out. |

- `missing_turn_baseline`: read one more page of earlier events.
- `multiple_source_anchors`: the file holds several sessions. Add
  `--source-anchor "$session"` with the `session_id` of this one.

A turn belongs to one Run. Do not start a second Run in a turn in which another
Run was active.

## Finish

1. In the last turn of the Run, save the events, import with `$start`, and end
   the Run with `--completeness partial --gap-reason uncollected_tail`. Keep
   `run_id`, `$start` and the month.
2. In the next turn of the session, save the events again into the same path and
   import the range with `--run "$run_id"`, `$start` and `$end`.
3. Delete the files.

If the session gets no further turn, another session of the same user can read
its events and do step 2. `art run defer` and `--finalize` do not take this
source.

The totals of a Run are always lower bounds. ART adds the coverage gap
`transcript_unrecorded_calls` itself. Before you share the records, move the ART
version that the data repository checks with to a release that has this command:
earlier validators reject the source.
