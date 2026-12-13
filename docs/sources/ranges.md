# Range import

A range selects part of a source for one Run. The sources below take
`--since-ms` and `--until-ms` for it, and `art ingest inspect` previews the
same selection. This page states what they share. The page of each source
states what its unit is, where a unit starts and when a unit is pending:

- [Claude Code session transcript](claude_code_transcript.md#range-import):
  a request.
- [Claude Code OTel logs](claude_code_otlp.md#ranges): a request with the
  tools that name it.
- [MiniMax Code](minimax_code_session_jsonl.md#range-import): a request
  with the tool calls it announced.
- [ZCode](zcode_session_store.md#ranges): a turn.

[Antigravity](antigravity_transcript.md) selects request groups by step
bounds or by time, [Codex Desktop](codex_desktop_jsonl.md) by ordinal, and
[OpenCode](opencode_session_store.md#ranges) by the `seq` of a message, as
their pages state.

## Bounds

`--since-ms` and `--until-ms` are times in milliseconds since the Unix
epoch, both inclusive and each optional. Preview and import apply them
alike. Adjacent Runs of one session use bounds that do not overlap, such as
`--until-ms T-1` for the earlier Run and `--since-ms T` for the later one.
The source is never copied or truncated to mark a Run. `art run start`
records no position in the source; the caller passes the bounds, such as the
start and end times of the Run.

## Unit and start point

A range selects whole units, and a selected unit brings every record of its
own. A unit is in the range when its start point is; its later records
follow it whatever their time, so a reply or a tool result dated after the
upper bound still belongs to the Run whose range holds the start. A bound
that falls inside a unit therefore selects the whole unit or none of it.

## The whole source is read, the selection is written

Recognition of the source, the supported engine range, the anchor, the
sessions it names, the links between records, completion, terminal
evidence, usage, end, latency and effort are judged on the whole source as
for an import without bounds, so a range never makes acceptable a source
that the whole import rejects for what it is, and a selected unit is the
same record that the whole import gives. A fault that belongs to one unit
fails the import, before writes, only when that unit is selected. The
checks of the write, duplicates in the target Run and records owned by
another Run (`record_owned_by_other_run`), apply only to the records this
import publishes.

## Pending units

A selected unit is pending while the rules of its source keep it
unpublished; the page of the source states when. `--finalize` states that
the source has stopped growing and publishes every selected unit in full.
Preview and import report the selected units still pending, without bounds
as with them.

A pending unit stays unpublished until an import of the same file whose
range holds its start point reports it published; the range of a later Run
never selects it. Its Run therefore holds no record of it, and nothing in
the Run would show that its usage is short. A pending count speaks only for
the file and range of the import that reported it: a Run may import several
files, and several ranges of one file, so a later import of another file,
or of another range of the same file, says nothing about units it did not
select. What a caller declares at `art run end` for a Run that still has
pending units is stated by the page of the source.

## Collecting a range again

The target Run is chosen as for any import, by `--run` or the active Run of
the worktree, never by the range. Importing the range of a Run that has
ended therefore names it, in the same data repository, with its month when
it differs from the current one; without `--run`, the import would write
into whichever Run is active now. Import the range again once its units are
complete, and at the latest once the session has ended, with `--finalize`.

## Ranges and ownership

Each unit has one start point, so ranges that do not overlap select
disjoint units, and identities by native IDs keep a repeated import of one
range idempotent. Ranges that overlap, or share an end point, conflict only
through a unit that both select: imported into one Run, its records are
duplicates and skipped; imported into a second Run after the first has
published any of its records, the second import fails with
`record_owned_by_other_run` and writes nothing. When the units in the shared
part are none, both imports succeed.
