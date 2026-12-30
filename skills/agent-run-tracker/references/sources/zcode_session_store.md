# ZCode session store

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Use the session ID and request window. A wait alone cannot identify a permission prompt.

`art ingest zcode` reads `$store`: the SQLite database in which ZCode keeps
every session of the user, `<data-dir>/db/db.sqlite`. It opens the file
read-only. Keep the file private.

Set `$session` to the ID of the session to import. It is required, and only its
digest is published. Set `$start` and `$end` to the times, in Unix milliseconds,
of the prompts that began the first and the last turn of this Run. Both ends are
inclusive. The bounds select whole turns by that time, and a request without a
turn by its own start.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect zcode \
  --run "$run" --year-month "$month" --file "$store" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```

| Field | Check |
| --- | --- |
| `range.first_turn_at_ms`, `range.last_turn_at_ms` | Must match the verified starts of the turns |
| `open_turns`, `pending_tools` | Turns that have not ended, and calls without a final result |
| `question_wait_ms` | The waits for a person's answer. A value can include a wait for a free execution slot, so check it before you declare it with `art run end --known-wait-ms`. |
| `unreconciled_turns` | Turns whose rows differ from the engine's own total. This changes no record. |

```sh
art --json --repo "$repo" --data-repo "$data" ingest zcode \
  --expect-run "$run" --year-month "$month" --file "$store" --source-anchor "$session" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

An open turn is not published. Import the same range again after it has ended.
Add `--finalize` to both commands only after the session has ended.

A subagent is a session of its own. Import it into its own Run, started with
`art run start --parent`.

The totals of a Run are always lower bounds, because the store does not prove
that it holds every request. ART adds the coverage gap
`transcript_unrecorded_calls` itself.
