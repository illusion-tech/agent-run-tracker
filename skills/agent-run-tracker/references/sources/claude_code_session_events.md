# Claude Code session events

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Collect complete pages and check the preceding cumulative reading before selecting turns.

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
2. Join the saved files into `$events` with a shell command, in any order. Never
   retype or edit a page: the numbers must not pass through a model. If a page
   came back inline, read it again with the ID of a later event as `before_id`:
   pages may overlap. If the whole session is still that short, import it in a
   later turn.
3. List the turns of this Run. `$run_started_at` is its `started_at_ms` from
   `art --json run status`.

   ```sh
   art --json ingest inspect claude-code-events --file "$events" --turns --since-ms "$run_started_at"
   ```

   - For a Run that has ended, add `--until-ms "$run_ended_at"` with the
     `ended_at_ms` that `art run end` printed.
   - If this session had a Run before this one, add
     `--previous-ended-ms "$previous_ended_at"` with the `ended_at_ms` of that
     Run, which `art --json report runs "$task" --run "$previous_run"` shows as
     well. The turn in which it ended is its own, whichever Run you import first.
     Never use the end of a Run of another session.

4. If `read_before_id` is not null, call `list_events` again with it as
   `before_id`, and repeat from step 2 with all pages. Take this value and not
   the `first_id` of the page: pages connect only through an event that both
   hold. When it is null, the file holds every turn of the Run and what came
   before.

The file holds the whole conversation. Keep it in a private directory of the
machine outside every repository, never commit, upload or quote it, and delete
it and the saved pages after the import.

## Import

Set `$start` to the `since_ms` of the last listing. If its `until_ms` is not
null, set `$end` to it and add `--until-ms "$end"` to both commands.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect claude-code-events \
  --run "$run" --year-month "$month" --file "$events" --since-ms "$start"
art --json --repo "$repo" --data-repo "$data" ingest claude-code-events \
  --expect-run "$run" --year-month "$month" --file "$events" --since-ms "$start" \
  --expect-selection "$selection"
```

| Field | Check |
| --- | --- |
| `turn_usage_records` | Usage records, one per turn and model. This source knows no requests: `requests` is `0` and `request_count_known` is `false`. |
| `range.first_turn_at_ms`, `range.last_turn_at_ms` | Must be the `started_at_ms` of the first and the last ended turn of the listing |
| `pending_requests`, `pending_tail_only` | The open turn. Nothing else can be pending. |
| `unmatched_turns` | Must be `0`, except for an older engine ([Unmatched turns](#unmatched-turns)) |
| `unreconciled_turns` | Turns whose usage is not proven to be their own. Only what the turn states itself is recorded. |
| `interrupted_turns` | Turns that never ended, as after a restart. Nothing of them is recorded. |
| `auxiliary_totals` | Usage of models that served no request of the agent, such as the summary of a fetched page. It is left out. |

### Unmatched turns

`unmatched_turns` counts the turns whose requests the file does not prove to be
complete. While it is not `0`, do not import. Read the pages again without `kinds`,
then list and preview again. If turns remain, look for the field
`begun_message_ids` in their `result` events:

- **The field lists messages.** The file still lacks some of them, or the input and
  cache counts of those it holds do not add up to the ones that the turn states.
  Read the missing pages first. Only if the platform returns nothing more, import
  what is left: such a turn records only the usage that it states itself, for the
  model `unknown`.
- **There is no such field.** The engine is an older one, such as 2.1.288, which
  does not list the messages of a turn. This is its normal result, so import. The
  turns record the usage that they state, without their tool calls, and the model
  only if the session used a single one.

### Errors

- `missing_turn_baseline` or `unconnected_pages`: pages are missing. List the
  turns again, use its `since_ms`, and follow `read_before_id`. If it is null and
  the listing still names `unconnected_pages`, leave the older pages out of
  `$events`.
- `missing_engine_version`: a turn lacks its first event. Read its pages again,
  without `kinds`.
- A turn of the listing with another `refusal` cannot be imported. If it is the
  first one, set `$start` to the `started_at_ms` of the next turn. If it is a
  later one, import the turns on each side of it as two ranges.
- `multiple_source_anchors`: the file holds several sessions. Add
  `--source-anchor "$session"` with the `session_id` of this one.
- `turn_usage_conflict`: an earlier import had fewer events of a turn, and its
  record holds the same usage. What it recorded stays. Do not delete records to
  import the turn again.

### Turns shared by two Runs

A turn belongs to the Run that was active when it began, or else to the first
Run that started in it. When one Run ends and the next one starts in one turn,
the whole turn is the first one's. Prefer to start the next Run in a new turn,
so that each has its own usage.

- `record_owned_by_other_run`: the range holds a turn of another Run. List the
  turns again with `--previous-ended-ms`.
- The listing has no turn and `read_before_id` is null: every turn of this Run so
  far is that of another Run. If the Run ends before it has a turn of its own,
  import nothing, and use these arguments of `art run end`:
  `--completeness partial --gap-reason uncertain_run_boundary`.

## Finish

1. In the last turn of the Run, save the events, import with `$start`, and end
   the Run with `--completeness partial --gap-reason uncollected_tail`. Keep
   `run_id`, `started_at_ms`, `ended_at_ms` and the month. If you also import
   earlier in the Run, always save to the same path. `$start` stays the same.
2. In the next turn of the session, save the events again into the same path,
   list the turns of the Run with its end, and import them with
   `--run "$run_id"`, `$start` and `$end`.
3. Remove only the private export copies you created, following the agreed retention policy.

If the session gets no further turn, another session of the same user can read
its events and do step 2. `art run defer` and `--finalize` do not take this
source.

The totals of a Run are never exact. ART adds the coverage gap
`transcript_unrecorded_calls` itself. `unseparated_turn_usage` marks a turn with
a compaction or a subagent: reports count only what the main loop used in it, as
a lower bound. Check that the data repository validator accepts session
events before sharing.
