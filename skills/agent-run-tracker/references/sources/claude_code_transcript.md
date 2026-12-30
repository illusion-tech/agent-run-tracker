# Claude Code session transcript

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Identify each authorized file and its bounds. Reconcile child and compaction work before closing the parent.

`art ingest claude-code` reads `$log`, one file of a Claude Code session at a
time. A session can have several files, each previewed and imported on its own.
Files written by an engine older than 2.1.335 are refused.

For T3 Code Desktop use [the T3 task procedure](../t3.md#collect-a-t3-task-across-engines)
on the main file. Include tool and thinking items, even if a response
has no visible text. Include server web search IDs. Check the selected
message counts, token fields and `pending_requests`. Recheck a pending
last message when the launch ends.
The direct commands below cannot assign a transcript to a T3 Run.

## Find the files

The files are in a project directory under `$CLAUDE_CONFIG_DIR/projects`, or
under `~/.claude/projects` when that variable is not set:

| File | Holds |
| --- | --- |
| `<session>.jsonl` | The main transcript |
| `<session>/subagents/agent-*.jsonl` | One subagent each |
| `<session>/subagents/model-calls/calls.jsonl.record` | The compaction log, first observed on engine 2.1.340. Look for it explicitly |

- For `anthropic/claude-code/desktop`,
  [locate the main transcript](../locating.md) within an authorized `projects`
  root. Lookup does not return the other files; look for them beside it. Check a
  fork that names another session ID by hand.
- Read the files where Claude Code wrote them. A copy or a backup of the main
  transcript cannot show whether the session made a compaction call, so the Run
  keeps lower bounds. Leave the compaction log in place until the Run is
  finalized.
- Import a session either from these files or from its
  [OTel logs](claude_code_otlp.md), never from both.

Before sharing, verify the data repository pin supports transcript
coverage proofs, including earlier compaction calls.

## Set the bounds

If the session served only this Run, use no bounds. If it also serves an earlier
or a later Run, save this Run's `$start` and `$end`, in Unix milliseconds, and
use them for every file. Both ends are inclusive. A request belongs to the Run
whose range holds its start, whenever its reply and tool results are written.

`$start` is the start of the first request of this task. Note it before
`art run start`:

- If the task has a prompt of its own, use the `timestamp` of that prompt.
- Otherwise, such as when one prompt asks for several tasks with a Run each, use
  the start of the task's first request, verified in the transcript: the
  `timestamp` of its `api-request`, or of its earliest message record when it
  has none. For a compaction call, use the `timestamp` of the `sent` record. The
  time of a shared prompt would also select the requests of the earlier task.
- If the task continues in a new session after the context ran out, the new file
  begins with records carried over from the previous session, which keep their
  original times. Import the previous session's file with its own bounds. Import
  the new file from the `timestamp` of the first prompt that it writes itself.

The first request often runs `art run start` itself, so it starts before
`started_at_ms`. Use `started_at_ms` only after you confirm that ART started
before the first request. A lower bound that is too late drops requests without
any pending count to show it, so stop if you cannot tell the first request from
the previous task's.

`$end` is the next Run's `$start` minus one. If no task follows yet, use the
time at which this Run's work in the session stops, never the moment of the
import: requests after the bound are left out, and no pending count shows them.

## Preview and import

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect claude-code \
  --run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end"
```

Compare `range.first_request_at_ms` and `range.last_request_at_ms` with the
starts you selected. The engine version comes from the records of the selected
requests; if they disagree or name none, omit `--harness-version` at the start
of the Run.

```sh
art --json --repo "$repo" --data-repo "$data" ingest claude-code \
  --expect-run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

1. Import the main transcript, then set `$log` to each subagent file and to the
   compaction log and repeat both commands with the same bounds, even when a
   file selects nothing. Without bounds, drop both options from both commands.
2. Import each file with one set of bounds per Run. An overlapping range adds
   nothing.
3. For an ended Run, **replace** `--expect-run "$run"` on the write with
   `--run "$run"`. Keep the original `--year-month "$month"`, bounds and
   fresh selection.

4. Add `--finalize` to both commands only after the session has stopped writing
   the file, and for a subagent file only after the subagent has handed its
   result back.

Repeating an import adds no duplicate requests. It can still add to
`events_written`: an import with other bounds, or of a file that has grown, can
write a new coverage proof even when it publishes nothing else.

## Follow up on pending records

Preview and import report what the range selects but cannot publish yet:

- `pending_requests` counts requests whose reply is not complete. An attempt
  that got no response stays pending until Claude Code writes the next request
  of the same agent.
- `pending_tools` counts tools without a result, or whose request is not
  published yet.
- A compaction call belongs to the range that holds its `sent` record and stays
  pending until its `came` record is written, even with `--finalize`.

A count speaks only for its file and range. Keep the last count of every file
and range imported into this Run, and import the same file with the same bounds
again once the pending records are written.

To [end the Run](../ingestion.md#finish-once), use the last counts:

- With zero pending records, [check the coverage proofs](#reach-exact-totals).
  Declare `complete` only when `run readiness` permits it and you verified
  the full session. If the missing proof is the only gap, use
  `--completeness partial --gap-reason transcript_unrecorded_calls`.
- The only pending records are the request that runs the import in this session,
  so every such count shows `pending_tail_only: true`: end with
  `uncollected_tail`, or [defer the end](../ingestion.md#defer-the-end) and
  close it with `art run finalize` after the session. Import every subagent file
  and the compaction log before you defer, because `finalize` reads again only
  the ranges that were imported.
- All ranges are confirmed and only `pending_tools` is positive. If
  `run end --help` supports `pending_tool_result`, use that code with
  `--completeness partial`. This preserves known model usage.
- Other requests are pending or the range is unconfirmed. Use
  `missing_response_records` and collect the range later. If both kinds
  of evidence are missing, name both codes.

## Reach exact totals

The totals of a transcript Run are lower bounds until ART can prove from the
imports that the Run holds every request of the agent, its subagents and its
compactions. To get there, import the main transcript, every subagent file and
the compaction log, each whole, from where Claude Code wrote it and with the
same bounds, and import each again with these bounds until nothing in it is
pending. The proof also needs an engine that ART has verified: `-p` from
2.1.352, or Desktop and the interactive CLI from 2.1.353.

If a Run keeps lower bounds, `art --json report doctor` lists the reasons in
`coverage_checks`:

| Check | Action |
| --- | --- |
| `coverage_proof_missing`, `requests_unproven` | Import the main transcript and the other files again into the Run, with its bounds |
| `selection_pending` | Import the file again with the same bounds once its pending records are written |
| `subagent_unproven` | Import the whole file of each launched subagent after it handed its result back, and the main transcript again once it holds the result of the launch. If the subagent works on past `$end`, import its file with this Run's bounds; the check passes once the next Run has imported the rest up to the final reply |
| `compaction_unproven` | Import the main transcript from where Claude Code wrote it, and the compaction log, with the same bounds |
| `compaction_unmatched` | Import the compaction log into the Run whose range covers the start of the call, with the bounds of that range. If no Run's range covers it, import the main transcript again from where Claude Code wrote it, with the same bounds and the log in place |
| `unanswered_attempt`, `engine_unverified` | None. The Run keeps its lower bounds |

A Run also keeps them when a subagent was launched in the background or when
part of a subagent's file is lost.

Claude Code Desktop can send a compaction call long before it writes the
boundary, also while no Run is active. Never move `--since-ms` back to reach
such a call: that adds usage from before the Run. The main transcript's import
finds the call in the log and pairs the boundary without counting it, as long as
no Run's range covers the call. A Run imported without `--until-ms` covers every
later call of its session.

If the compaction log was gone at `art run finalize` and the check is
`compaction_unproven`, put the log back. Then import the main transcript and the
log with `--run "$run"`, the same `--since-ms` and the cutoff of `art run defer`
as `--until-ms`.
