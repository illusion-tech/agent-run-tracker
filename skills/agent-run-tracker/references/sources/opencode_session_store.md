# OpenCode session store

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Check the session, sequence range and any inherited history. Repeat the preview if the live store changes.

`art ingest opencode` reads `$store`: the SQLite database in which OpenCode
keeps every session of the user, `<data-dir>/opencode.db`. It opens the file
read-only. Keep the file private.

Set `$session` to the ID of the session to import, `ses_…`. It is required, and
only its digest is published. Set `$first` and `$last` to the `seq` of the first
and the last message of this Run. Both ends are inclusive, and the tool calls of
a message follow it.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect opencode \
  --run "$run" --year-month "$month" --file "$store" --source-anchor "$session" --from-seq "$first" --to-seq "$last"
```

| Field | Check |
| --- | --- |
| `range.first_seq`, `range.last_seq` | The published messages, without pending messages and copied history |
| `pending_messages`, `pending_tools` | Messages that are still streaming, and calls without an end |
| `subagent_session` | If `true`, import this session into its own Run, started with `art run start --parent` |
| `forked_session`, `copied_history` | A fork repeats messages of its original session. They are not published, because they belong to the Run of that session. |

```sh
art --json --repo "$repo" --data-repo "$data" ingest opencode \
  --expect-run "$run" --year-month "$month" --file "$store" --source-anchor "$session" --from-seq "$first" --to-seq "$last" \
  --expect-selection "$selection"
```

A pending message or call is not published. Import the same range again after it
has ended. Add `--finalize` to both commands only after the session has ended.

`invalid_opencode_row` means that the store holds something OpenCode does not
write, such as a call without an ID. Nothing is written, and the same import
fails again. Never change the store. If the error names a message with its
`seq`, the rest can still be imported: tell the user, and with their consent
import the ranges before and after that `seq`. The message and all its calls are
then missing from the Run.

The totals of a Run are always lower bounds:

- The store does not state the provider's input usage or the source of a cost,
  so requests have no input tokens and no cost.
- Calls that leave no message, such as the one that titles a session, are not
  recorded. Neither is the usage of a context compaction, because its message
  does not state how many calls it made.

ART adds the coverage gap `transcript_unrecorded_calls` to every Run with
requests of this source. If the range has no request at all, such as one of only
compactions, declare the gap yourself:

```sh
art run end --expect-run "$run" --require-ready --status succeeded --completeness partial --gap-reason transcript_unrecorded_calls
```

If `run end --help` lacks `--expect-run`, follow the
[older writer procedure](../../SKILL.md#record-and-verify).
