# Import only this run

These commands use the verified active run in the business worktree.
For a different or missing pointer, follow
[saved-run recovery](reconciliation.md#recover-a-saved-run).
Keep `$log` private. Match the export format as well as the harness name.

| Adapter | Usable source | Boundary check |
| --- | --- | --- |
| `codex` | Codex CLI event JSONL with `turn.completed` and item events | The adapter treats usage as cumulative. Confirm the stream starts with this run. A later snapshot may include earlier tasks. |
| `codex` | Codex Desktop native session JSONL | Keep the whole file private. Select this Run by inclusive ordinal bounds. The prefix supplies context and the cumulative baseline. |
| `claude-code` | Claude Code OTel, Agent SDK or stream JSONL | Check that request records and any final `modelUsage` cover this run. Do not add parent totals to child totals. |
| `antigravity` | Antigravity transcript JSONL | Select request groups using the step or timestamp bounds recorded for this run. |

A desktop session file need not match a CLI export. The `v0.2.1` release
predates Codex Desktop support. Check `art ingest codex --help` for
`--from-ordinal` before using it. If the source, session boundary or
cumulative baseline cannot be established, skip the import and record the gap.
Changing a counter label cannot subtract earlier usage.

## Inspect before writing

For a dedicated Codex CLI or Claude Code export, set `$adapter` to `codex` or
`claude-code`. Inspect first.

```sh
art --json ingest inspect "$adapter" --file "$log"
```

Require exit code 0, `ok: true`, no `redaction_violations` and plausible
`events`, `requests` and `tools`. An empty parse does not establish coverage.
Recheck `art --json run status` and import the same source.

```sh
art --json ingest "$adapter" --file "$log"
```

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

Verify the returned `run_id`, `events_written` and
`events_skipped_duplicate`. An identical replay should add no events. Keep the
same options and private producer registries for retries. A copy of the whole
log, or one truncated at the tail, reuses the original producer; a CRLF copy
of an LF log counts as the same log. Head-cut parts must overlap the imported
data by at least one event to keep exact cumulative totals; otherwise ART keeps
the observed usage and reports the complete total as unknown. Claude Code
events are also recognized by native ID (`events_skipped_native_duplicate`).
Codex and Antigravity logs have no native IDs: do not cut their head or pass a
different producer ID. A log imported before ART recorded content
fingerprints is known only by its path: re-import it from that path once, or
pass its original `--producer-id`, before importing a copy. Stop on conflicts
and entity ID collisions.

## Finish once

Recheck `art --json run status` in the original worktree. Require the saved
destination, month, run ID, session ID and start time to match. If the
pointer is missing, unreadable or different, **do not end the run**.
Set `$status` to the actual outcome, one of `succeeded`, `failed`,
`cancelled`, `aborted` or `incomplete`. Choose **one** end command.

For confirmed coverage, use `art --json run end --status "$status" --completeness complete`.
The CLI defaults to `complete` even when no usage was imported.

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
