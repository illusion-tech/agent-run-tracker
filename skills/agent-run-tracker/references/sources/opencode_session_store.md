# OpenCode session store

`art ingest opencode` reads an OpenCode session store
(`<data-dir>/opencode.db`), opened read-only. Select this Run by inclusive
message bounds on `seq`: `--from-seq` is the `seq` of the task's first
message, `--to-seq` that of its last. A message that is still streaming
publishes nothing until it settles, so the totals of the Run stay lower
bounds.

For OpenCode, the source is the session store itself: one SQLite database
that holds every session of the user, so keep the file private.
`--source-anchor` names the session to import and is required; only its
digest is published. A session that a parent started (a subagent session)
imports into its own Run, started with `art run start --parent`. A message
that is still streaming is counted in `pending_messages` and publishes
nothing until it settles, so import the same range again later; add
`--finalize` to both commands only after the session has ended. A context
compaction produces no records at all: its message is an operation's
cumulative usage over zero to several model calls, not a call of its own,
and its usage is unrecorded — missing from the observed totals, not part
of them. Requests that leave no message, such as the call that titles a
session, are unrecorded the same way. When a selection records no request
at all — only compactions, say — ART adds no coverage gap of its own;
declare it when the Run ends:

```bash
art run end --status succeeded --completeness partial --gap-reason transcript_unrecorded_calls
```

```sh
art --json ingest inspect opencode --file "$store" --source-anchor "$session" --from-seq "$first" --to-seq "$last"
```

Check `range.first_seq` and `range.last_seq` for published messages.
Copied history and pending messages are excluded. The engine evidence
comes from this session's `session_v2.version`.

```sh
art --json ingest opencode --file "$store" --source-anchor "$session" --from-seq "$first" --to-seq "$last"
```
