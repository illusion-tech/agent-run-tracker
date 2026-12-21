# Claude Code session transcript

For `anthropic/claude-code/desktop`, [locate the primary transcript](../locating.md)
within an authorized `projects` root. Inspect subagent files and mixed-ID
forks manually. For continuations choose the first new request after
inherited history even when the new ID covers every record.

For `art ingest claude-code`, check these files under the authorized
`~/.claude/projects/<project>/` directory. Preview and import each separately.

- `<session>.jsonl` holds the main transcript.
- `<session>/subagents/agent-*.jsonl` holds individual subagents.
- `<session>/subagents/model-calls/calls.jsonl.record` holds compactions
  when present. The earliest observed engine is 2.1.340. Sessions compacted
  only on 2.1.337 or earlier had no such file. Check for it explicitly.

Before sharing compaction records, upgrade the data repository's readers
and validator to a version that supports them. The same holds for the
coverage proof (`transcript_coverage`) that every import of these files
writes beside its records: an import that only leaves units pending still
writes one and reports it in `events_written`, and importing the same
file with other bounds writes another.

Choose either these files or OTel for a session. Keep inclusive millisecond
bounds when a session spans Runs. Transcript totals stay lower bounds until
the Run's coverage proofs pass every check: import the main transcript,
every subagent file and the compaction log from where the harness wrote
them, whole, with the same bounds, even when a file selects nothing, and
import each again with the same bounds once nothing in it is pending. A
copy of the main transcript cannot show that its session made no
compaction call, and a copy that lacks part of a subagent's file proves
nothing of that subagent. Import each file once per Run with one set of
bounds; an overlap proves nothing more. Finalize a subagent file only
after the subagent has handed its result back; a subagent still working
past the Run's upper bound passes once its file is imported with the same
bounds and the next Run imports the rest up to its final reply. A launch
whose result is not written yet, or a resumed subagent whose latest
launch has not ended, keeps the lower bound until the main transcript and
the subagent file are imported again. `art report doctor` lists the
checks a Run misses in `coverage_checks`.

For a Claude Code session transcript, inspect without an execution ID. If
the session served only this Run, no bounds are needed. If it also serves an
earlier or a later Run, save this Run's bounds for each file. Adjacent Runs
share one boundary: the earlier Run's `$end` is the later Run's `$start`
minus one.

- `$start` is the start of the first request of this task, from the
  transcript, the starting log boundary noted before `art run start`:
  - the `timestamp` of the user prompt that began the task, when the task
    has a prompt of its own;
  - otherwise, such as when one prompt asks for several tasks with a Run
    each, the start of the task's first request as verified in the
    transcript. Use the `timestamp` of its `api-request`, or of the earliest
    message record when it has none. For a compaction use the `sent`
    record's `timestamp`. A shared prompt's time would select the earlier
    task's requests too.

  That request often runs `art run start` itself, so it starts before
  `started_at_ms`. Use `started_at_ms` only after confirming that ART
  started before the task's first request.

  When the task continues in a new session after the context ran out, the
  new file begins with records carried over from the previous session,
  which keep their original times. Import the previous session's file
  with its own bounds, and the new file from the `timestamp` of the first
  prompt the new file writes itself, never from the task's first prompt.
- `$end` is the next Run's `$start` minus one, or when this Run's work in
  the session stopped if no task follows yet.

A request belongs to the Run whose range holds its start, whenever its
reply and tool results are written. A lower bound set too late drops the
task's first requests without any pending count to show it, so stop if the
task's first request cannot be told apart from the previous task's.

```sh
art --json ingest inspect claude-code --file "$log" --since-ms "$start" --until-ms "$end"
```

Compare the preview's first and last request times with the selected
starts. The engine version comes from the selected requests' records.
Omit it at Run start when the records disagree or supply no version.

A growing Claude Code transcript publishes its last message and open tools
only with `--finalize`; add it to both commands only after the session has
stopped writing to the file.

```sh
art --json ingest claude-code --file "$log" --since-ms "$start" --until-ms "$end"
```

Repeat both commands with `$log` set to each authorized subagent file and
the compaction log when present. A compaction belongs to the range holding
its `sent` time even if `came` arrives later. A lone `sent` stays pending
even with `--finalize`. Repeat the same bounds once `came` arrives. For an
ended Run add `--run "$run"` to target that Run. Replaying a file or its
copy adds no duplicate requests. Import the main transcript from where the
harness wrote it, its own `<session>.jsonl` under
`$CLAUDE_CONFIG_DIR/projects` or `~/.claude/projects`: only there can its
coverage proof state that the session made no compaction call. A copy,
even in a directory of the same name, or a backup beside it, cannot. Leave
the session's compaction log where the harness wrote it until the Run is
finalized: a log that was moved, replaced or emptied tells nothing. If it
was gone at `art run finalize` and `coverage_checks` lists
`compaction_unproven`, put it back, then import the main transcript and
the log with `--run "$run"`, the same `--since-ms` and the cutoff of
`art run defer` as `--until-ms`.

Without bounds, drop both options from both commands.

Each Claude Code preview and import reports `pending_requests` and
`pending_tools`: requests in the range whose reply is not complete, and
tools without a result yet or whose request is not yet published, even when
the result is written. An attempt that got no response is complete and does
not count once Claude Code has written the next request of the session,
whatever that one sends; releases up to `v0.5.1` require that it sends the
same request again, and count the attempt until `--finalize` otherwise. A
count speaks only for that file and range. Keep the last count of every file
and range imported into this Run, and import the same file with the same
bounds again after the pending records are written.
When [ending the run](../ingestion.md#finish-once), declare complete
coverage only if every file and range has reported zero since its last
nonzero count. If any still reports pending records, for example because the
session has moved on to the next task before a reply was written, end the
run with the `missing_response_records` gap shown there and collect the
range later. When the only pending records are the request that runs the
import in this session, every such report shows `pending_tail_only: true`:
end with `uncollected_tail` instead, as shown there, or defer the end with
`art run defer` and close it after the session with `art run finalize`; import
every subagent file and the compaction log into the Run before deferring, since
`finalize` reads again only the ranges imported before. Set `--until-ms` to
when the Run's work stops, never to the moment of the import: a bound before
the import leaves out the requests after it with no pending count to show
it.
