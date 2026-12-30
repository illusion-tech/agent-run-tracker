# Range import

A range selects part of a source for one Run. This page states what the sources
that take `--since-ms` and `--until-ms` share. The page of each source states
what its unit is, where a unit starts, when a unit is pending and what a Run
declares at `art run end` when it still has pending units:

| Source | Unit |
| --- | --- |
| [Claude Code session transcript](claude_code_transcript.md#range-import) | A request |
| [Claude Code OTel logs](claude_code_otlp.md#ranges) | A request with the tools that name it |
| [Claude Code session events](claude_code_session_events.md#ranges) | A turn with its tool calls |
| [MiniMax Code](minimax_code_session_jsonl.md#range-import) | A request with the tool calls it announced |
| [ZCode](zcode_session_store.md#ranges) | A turn |

Three sources state rules of their own: [Antigravity](antigravity_transcript.md)
selects request groups by step bounds or by time,
[Codex Desktop](codex_desktop_jsonl.md) selects by ordinal, and
[OpenCode](opencode_session_store.md#ranges) by the `seq` of a message.

## Bounds

`--since-ms` and `--until-ms` are times in milliseconds since the Unix epoch,
both inclusive and each optional. A file can grow between preview and import.
Use a [target-bound preview](../cli-design.md#confirm-a-direct-import)
and `--expect-selection` to detect changes to the selected evidence,
including results outside the interval that belong to calls inside it.

Adjacent Runs of one session use bounds that do not overlap, such as
`--until-ms T-1` for the earlier Run and `--since-ms T` for the later one. The
source is never copied or truncated to mark a Run. `art run start` records no
position in the source, so the caller passes the bounds. Take them from the
source, not from the recorded start of the Run: the request that runs
`art run start` usually begins before that time, and a range that starts later
drops it without any pending count to show it.

## Unit and start point

A range selects whole units, and a selected unit brings every record of its own.
A unit is in the range when its start point is. Its later records follow it
whatever their time, so a reply or a tool result dated after the upper bound
still belongs to the Run whose range holds the start. A bound that falls inside
a unit therefore selects the whole unit or none of it.

## The whole source is read, the selection is written

Everything is judged on the whole source, as for an import without bounds: the
recognition of the source, the supported engine range, the anchor, the sessions
it names, the links between records, completion, terminal evidence, usage, end,
latency and effort. Two things follow:

- A range never makes acceptable a source that the whole import rejects for what
  it is.
- A selected unit is the same record that the whole import gives.

A fault that belongs to one unit fails the import, before writes, only when that
unit is selected. The checks of the write, which are duplicates in the target
Run and records owned by another Run (`record_owned_by_other_run`), apply only
to the records this import publishes.

## Pending units

A selected unit is pending while the rules of its source keep it unpublished.
`--finalize` states that the source has stopped growing and publishes every
selected unit in full; Claude Code session events do not take it, because an
open turn states no usage. Preview and import report the selected units still
pending, with or without bounds.

A pending unit stays unpublished until an import of the same file whose range
holds its start point publishes it; the range of a later Run never selects it.
Until then its Run holds no record of it, and nothing in the Run would show that
its usage is short.

A pending count speaks only for the file and range of the import that reported
it. A Run may import several files, and several ranges of one file, so a later
import of another file or range says nothing about units it did not select.

## Collecting a range again

Import the range again once its units are complete, and at the latest once the
session has ended, with `--finalize`.

The target Run is chosen as for any import, by `--run` or the active Run of the
worktree, never by the range. Importing the range of a Run that has ended
therefore names that Run with `--run`, in the same data repository, and names
its month when it differs from the current one. Without `--run`, the import
would write into whichever Run is active now.

## Ranges and ownership

Each unit has one start point, so ranges that do not overlap select disjoint
units. Identities by native IDs keep a repeated import of one range idempotent.

Ranges that overlap, or share an end point, conflict only through a unit that
both select:

- Imported into one Run, its records are duplicates and are skipped.
- Imported into a second Run after the first has published any of its records,
  the second import fails with `record_owned_by_other_run` and writes nothing.

When the shared part holds no unit, both imports succeed.
