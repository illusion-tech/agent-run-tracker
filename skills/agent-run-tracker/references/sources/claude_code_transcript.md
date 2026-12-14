# Claude Code session transcript

For `anthropic/claude-code/desktop`, [locate the primary transcript](../locating.md)
within an authorized `projects` root. Inspect subagent files and mixed-ID
forks manually. For continuations choose the first new request after
inherited history even when the new ID covers every record.

`art ingest claude-code` reads a Claude Code session transcript
(`~/.claude/projects/<project>/<session>.jsonl`) and its subagent files.
Import the session file and each subagent file separately. Select this Run
by inclusive millisecond bounds when the session spans several Runs. The
transcript misses some API calls, so totals stay lower bounds.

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
    transcript: the `timestamp` of its `api-request`, or of the earliest
    record of its message when it has none. A shared prompt's time would
    select the earlier task's requests too.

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
range later.
