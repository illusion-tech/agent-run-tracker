# Import only this run

These commands use the verified active run in the business worktree.
For a different or missing pointer, follow
[saved-run recovery](reconciliation.md#recover-a-saved-run).
Keep `$log` private. Match the export format as well as the harness name.

| Adapter | Usable source | Boundary check |
| --- | --- | --- |
| `codex` | Codex CLI event JSONL with `turn.completed` and item events | The adapter treats usage as cumulative. Confirm the stream starts with this run. A later snapshot may include earlier tasks. |
| `codex` | Codex Desktop native session JSONL | Keep the whole file private. Select this Run by inclusive ordinal bounds. The prefix supplies context and the cumulative baseline. |
| `claude-code` | Claude Code session transcript (`~/.claude/projects/<project>/<session>.jsonl`) and its subagent files | Import the session file and each subagent file separately. Select this Run by inclusive millisecond bounds when the session spans several Runs. The transcript misses some API calls, so totals stay lower bounds. |
| `antigravity` | Antigravity transcript JSONL | Select request groups using the step or timestamp bounds recorded for this run. |
| `mcode` | MiniMax Code session log (`<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<session>/messages.jsonl`) | The session ID comes from the `manifest.json` next to the log; it is checked, not published. Select this Run by inclusive millisecond bounds on the creation time of each request. The log holds the replies of one session only, so the totals of the process stay lower bounds. |
| `zcode` | ZCode session store (`<data-dir>/db/db.sqlite`), opened read-only | `--source-anchor` names the session to import and is required; only its digest is published. Select this Run by inclusive millisecond bounds on the start of each turn. A turn that is still open publishes nothing until the engine ends it, so the totals of the Run stay lower bounds. |

A desktop session file need not match a CLI export. Releases before `v0.3.0`
predate Codex Desktop support. Check `art ingest codex --help` for
`--from-ordinal` before using it. If the source, session boundary or
cumulative baseline cannot be established, skip the import and record the gap.
Changing a counter label cannot subtract earlier usage.

## Inspect before writing

For a dedicated Codex CLI export, choose one stable execution ID for this
`exec` or `exec resume` output and save it as `$exec`. Reuse it for every
preview and replay of the same output, and never reuse it for another
output. Only its digest is published. Inspect first.

```sh
art --json ingest inspect codex --file "$log" --execution-id "$exec"
```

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

Require exit code 0, `ok: true`, no `redaction_violations` and plausible
`events`, `requests` and `tools`. An empty parse does not establish coverage.
A growing Claude Code transcript publishes its last message and open tools
only with `--finalize`; add it to both commands only after the session has
stopped writing to the file. Recheck `art --json run status` and import the
same source with the same options, including the same bounds.

```sh
art --json ingest codex --file "$log" --execution-id "$exec"
art --json ingest claude-code --file "$log" --since-ms "$start" --until-ms "$end"
```

Without bounds, drop both options from both commands. Never widen or drop
the bounds of a shared session on a later import: a range without this
Run's upper bound also selects the next Run's requests, and that Run's own
import then fails with `record_owned_by_other_run`.

Each Claude Code preview and import reports `pending_requests` and
`pending_tools`: requests in the range whose reply is not complete, and
tools without a result yet or whose request is not yet published, even
when the result is written. An attempt that Claude Code resent after it
got no response is complete and does not count; releases up to `v0.3.1`
count it until `--finalize`. A count speaks only for that file and range.
Keep the last count of every file and range imported into this Run, and
import the same file with the same bounds again after the pending records
are written. When [ending the run](#finish-once), declare complete coverage
only if every file and range has reported zero since its last nonzero
count. If any still reports pending records, for example because the
session has moved on to the next task before a reply was written, end the
run with the `missing_response_records` gap shown there and collect the
range later.

A Claude Code session whose OTel logs were captured from its start can be
imported from them instead, with `ingest claude-code-otel` and the same
bounds; the file may hold several sessions, so pass the session ID with
`--source-anchor`. Choose one source per session: once either source has
written a record of a session, the other fails with
`anchor_source_conflict`. A tool whose request has not arrived counts in
`pending_tools` like any other, and `--finalize` never publishes it.

For Codex Desktop, save the first position of this Run and its last position.
Keep adjacent ranges disjoint. Ordinals start at zero in an unnumbered file
and count nonblank records. Never use a native session ID as an ART identifier.

```sh
art --json ingest inspect codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

Require `source = codex_desktop_jsonl`. Check `gap_reasons` and
`usage_summaries` separately from requests. After verifying ownership, import.

```sh
art --json ingest codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

Repeat with the original prefix and lower bound to capture pending tools.
Results after the upper bound can still complete selected calls. Recheck
`pending_tools` and `incomplete_tail`. Use `--finalize` only on a stopped log.
Record partial coverage when evidence is missing. Check that the dataset
validator accepts unknown tool status before publishing.

For Antigravity, use the same inclusive range for both commands.

```sh
art --json ingest inspect antigravity --file "$log" --from-step "$first" --to-step "$last"
```

After the same checks, import that range.

```sh
art --json ingest antigravity --file "$log" --from-step "$first" --to-step "$last"
```

Alternatively use `--since-ms "$start" --until-ms "$end"` for inclusive
millisecond bounds. Keep adjacent runs disjoint. While a transcript grows,
leave pending tool results deferred. Add `--finalize` to both commands only
after the source session has ended.

For MiniMax Code, save the creation time (`message.timestamp`) of this Run's
first and last request from the session log. The bounds select requests by
that creation time, both inclusive, and the tool calls a selected request
announced follow it. Every record is keyed by the upstream ID that survives a
rewrite of the history — a request by its `responseId`, a tool by its
`toolCallId` — so a log that grows, is rebuilt by compaction or is inherited
by a fork keeps the identity of the records already imported.

```sh
art --json ingest inspect mcode --file "$log" --since-ms "$start" --until-ms "$end"
```

The session anchor comes from the `manifest.json` next to the log; it is
checked, not published, so no `--source-anchor` is needed. An anchor that
contradicts the manifest fails. Each preview and import reports `pending_tools`: the calls
that were announced but have no result yet. While the session grows, leave
them deferred; add `--finalize` to both commands only after it has ended.

```sh
art --json ingest mcode --file "$log" --since-ms "$start" --until-ms "$end"
```

For ZCode, the source is the session store itself: one SQLite database
that holds every session of the user, so keep the file private.
`--source-anchor` names the session to import and is required; only its
digest is published. Save the start time of the prompt that began this
Run's first and last turn. The bounds select whole turns by that start,
both inclusive, and a request with no turn is selected by its own start.
A turn that is still open is counted in `open_turns` and publishes nothing
until the engine ends it, so import the same range again later; add
`--finalize` to both commands only after the session has ended.

```sh
art --json ingest inspect zcode --file "$store" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```

```sh
art --json ingest zcode --file "$store" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```

Verify the returned `run_id`, `events_written` and
`events_skipped_duplicate`. An identical replay should add no events, even
from a moved or copied log or under another producer. Keep the same range,
execution ID and finalization options for retries. A record that already
belongs to another Run fails with `record_owned_by_other_run`; do not import
it twice. Stop on conflicts.

## Finish once

Recheck `art --json run status` in the original worktree. Require the saved
destination, month, run ID and start time to match, and `task_ids` to hold
every work item of the Run; link a missing one with `run link-task` first. If the
pointer is missing, unreadable or different, **do not end the run**.
Set `$status` to the actual outcome, one of `succeeded`, `failed`,
`cancelled`, `aborted` or `incomplete`. Choose **one** end command.

For confirmed coverage, use `art --json run end --status "$status" --completeness complete`.
The CLI defaults to `complete` even when no usage was imported.

If any Claude Code file and range imported into this Run still reports
pending requests or tools, declare the gap instead. After the end, collect
that range again as [saved-run recovery](reconciliation.md#recover-a-saved-run)
describes; the declaration stays.

```sh
art --json run end --status "$status" --completeness partial --gap-reason missing_response_records
```

For an unsupported export, keep the run and any real commit links.

```sh
art --json run end --status "$status" --completeness partial --gap-reason unsupported_harness_adapter
```

Use a specific gap code such as `missing_usage` or `uncertain_run_boundary`
for other known gaps. Use `--completeness unknown` with a reason if coverage
cannot be assessed. Leave unknown counts and cost `null`.

Verify `art --json run status` now shows `active: null`. If it does not,
inspect the record before taking action. [Validate and report](reconciliation.md)
even for runs without commits.
