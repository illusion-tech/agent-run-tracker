# Import only this run

Discovery and preview work without an active Run. The write commands
below use the verified active run in the business worktree.
For a different or missing pointer, follow
[saved-run recovery](reconciliation.md#recover-a-saved-run).
Keep paths, session IDs and local diagnostics private. Match the export
format as well as the harness name.

## Choose a reader

Use the [checked harness ID](../SKILL.md#check-identity-offline).

```sh
art --json ingest capabilities --harness "$harness"
```

Read `supported`, then choose a `sources` entry by its actual format.
Check `required_args`, `ranges`, `guidance`, `version_source` and
`pending_fields`. Multiple formats can share a harness or adapter.
An adapter name such as `mcode` is an argument to ART. A matching
executable on PATH is unnecessary. An unavailable file is a separate
problem from an unsupported format. Never substitute a different session.
If the file is unknown and this source has `locate.supported: true`, see
[locating a desktop session](locating.md) for the directory authorization,
private handoff and preview checks. A missing capability requires `--file`.

If the source, session boundary or cumulative baseline cannot be
established, skip the import and record the gap. Changing a counter label
cannot subtract earlier usage.

Each source has a page of its own with the steps of its import: where the
file is, how this Run is selected in it, and the commands. Read the page of
the source before the first preview.

| `art ingest` | Source |
| --- | --- |
| `codex` | [Codex CLI event JSONL](sources/codex_cli_jsonl.md) |
| `codex` | [Codex Desktop native session JSONL](sources/codex_desktop_jsonl.md) |
| `claude-code` | [Claude Code session transcript](sources/claude_code_transcript.md) |
| `claude-code-otel` | [Claude Code OTel logs](sources/claude_code_otlp.md) |
| `copilot-otel` | [GitHub Copilot OTel logs](sources/copilot_otel.md) |
| `copilot-session` | [GitHub Copilot session journal](sources/copilot_session_journal.md) |
| `antigravity` | [Antigravity transcript JSONL](sources/antigravity_transcript.md) |
| `mcode` | [MiniMax Code session log](sources/minimax_code_session_jsonl.md) |
| `zcode` | [ZCode session store](sources/zcode_session_store.md) |
| `opencode` | [OpenCode session store](sources/opencode_session_store.md) |

## Inspect before writing

1. Get permission to read the selected session and file. Verify the work
   item's starting position independently, often before `run start`.
   Keep the original file intact. Even a bounded preview can read earlier
   records to establish context and a cumulative baseline.
2. Use the source page's `art --json ingest inspect` command. Require exit
   0, `ok: true`, `dry_run: true`, no `redaction_violations` and a matching
   `identity.source`. Compare `range.requested` and the observed first and
   last positions. Check missing times, pending counts and incomplete
   tails. Leave `--finalize` off while the source is active.
3. Check `identity.observed_models` against the session. Different spellings
   can resolve to one `canonical_id`. Unknown free text is withheld. Add
   the rows' request counts and `identity.unattributed_requests` to
   reconcile `requests`. Never pick a commit model by frequency. Check
   `version_reason` if `identity.harness_version` is null.
4. A successful preview cannot prove work-item ownership or complete
   coverage. An empty selection may have missed a request or deferred it.
   Recheck the boundary and pending evidence before proceeding. Stop here
   for a preview-only request.
5. For authorized collection, [start or resume](../SKILL.md#start-or-resume)
   and verify `art --json run status` before writing. Preview the final
   selection again if the source grew. Import with the same reader,
   file, session, execution ID, bounds and finalization options.

Never widen or drop the bounds of a shared session on a later import: a
range without this Run's upper bound also selects the next Run's requests,
and that Run's own import then fails with `record_owned_by_other_run`.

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
pending requests or tools, declare the gap instead. When the Run imports its
own session, the request that runs the import is still in flight. If every
file and range last reported either nothing pending or
`pending_tail_only: true`, declare only the uncollected tail:

```sh
art --json run end --status "$status" --completeness partial --gap-reason uncollected_tail
```

ART checks this against the imports recorded in the same worktree, each of
which must have read the file's current content, and refuses it otherwise;
import such a range again when told it is unconfirmed. Otherwise declare
missing responses; ART refuses `complete` while a recorded import still
reports pending units. After the end,
collect that range again as [saved-run recovery](reconciliation.md#recover-a-saved-run)
describes; either declaration stays.

```sh
art --json run end --status "$status" --completeness partial --gap-reason missing_response_records
```

When something will run after the session stops, such as a session-end
hook or the next session in the repository, defer the end instead of
declaring the tail. The Run must hold only Claude Code transcript imports
from this worktree:

```sh
art --json run defer --status "$status"
```

This releases the pointer and records every imported range, closed at that
moment. After the session stops writing, from any worktree of the same
repository:

```sh
art --json run finalize --run "$run_id"
```

It imports each range again with `--finalize` and ends the Run as
`complete` when nothing stays pending or lacks a terminal record. On
`finalize_unstable`, retry once the session has stopped writing. On
`finalize_incomplete`, retry later, or add `--allow-partial` to end the Run
as `partial` with `missing_response_records`. Do not import into a
deferred Run or end it with `art run end` as complete; ART refuses both. `art run deferred` lists
the Runs still waiting; `finalize` does not publish.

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
