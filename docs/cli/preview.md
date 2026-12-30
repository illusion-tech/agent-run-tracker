# Preview and confirm an import

[Command reference](../cli-design.md)

Review the selected source, counts, range and destination. Repeat the preview if any input changes.

## Preview identity and selection

```sh
art --json ingest inspect mcode --file "$log" --since-ms "$start" --until-ms "$end"
```

Read only a file and session that you are authorized to inspect. An ordinary
preview needs neither ART configuration nor a Run. It may read records outside the
selection to resolve context. Omit `--finalize` for a log that is still being
written.

Without a destination or `--evidence-file`, the preview reports the source
before the duplicate and ownership checks. It opens no Run and changes no
stored event. The standalone Copilot previews are file diagnostics.
It cannot prove ownership or coverage, or decide which model a commit should
declare. After you have checked the selection and the active Run, use the same
file, source options and bounds for an authorized import.

- **Source.** `identity.source` names the detected format. An empty Codex file
  can leave it unknown. `registry_version` names the bundled registry.
- **Models.** `identity.observed_models` groups requests by the spelling
  observed in the log. The
  [report rules](../architecture/measurements.md#34-model-ids-modelrs) resolve `canonical_id`,
  and `registered` describes the resolved ID. For example, `MiniMax-M4` and
  `minimax/MiniMax-M4` stay in separate rows with the same registered ID.
  Check a declaration with `registry check`.
- **Unknown models.** An unknown or ambiguous name can contain arbitrary
  private text. Such names share one row with both IDs null and
  `registered: false`; the log and the import keep their spelling. The preview
  displays only spellings that the registry backs, without surrounding
  whitespace or control characters. Missing names and the `unknown` sentinel
  count toward `identity.unattributed_requests`.
- **Counts.** The `requests` of the rows and `identity.unattributed_requests`
  add up to the top-level request count. Tools, pending requests and Codex
  Desktop usage summaries contribute nothing to it. Claude Code session events
  state the usage of turns, so they report no requests,
  `request_count_known: false` and `turn_usage_records`, the same count as the
  report. The `turn_usage_records` of the rows and
  `identity.unattributed_turn_usage_records` add up to it.
- **Versions.** For T3 the source's engine version goes to
  `identity.runtime_version` with `runtime_version_reason` on failure.
  `identity.harness_version` stays null. For direct entry points,
  `identity.harness_version` is an observed engine version
  of three numeric parts. When it is null, `version_reason` is `missing` (no
  evidence), `conflict` (different versions), `invalid` (unsafe or unsupported
  text) or `redaction` (a public-event check failed). A redaction failure also
  withholds every model and counts all requests as unattributed. A source that
  requires a supported engine still rejects a log whose engine is missing or
  unsupported. Evidence at session level may be available even for an empty
  range.
- **Range.** `range.requested` holds only the given bounds, and `unit` names
  the selection unit of the source. The matching `first_*` and `last_*` fields
  are the minimum and maximum observed positions, null when nothing is
  selected. Time fields use Unix milliseconds, and `missing_times` counts the
  units without a usable timestamp.

| Source | Actual bounds in `range` | Version evidence |
| --- | --- | --- |
| Codex CLI | Whole execution, null unit and inclusivity | None |
| Codex Desktop | `first_ordinal`, `last_ordinal` of the selected complete log records | Session metadata `payload.cli_version` |
| Claude Code transcript | `first_request_at_ms`, `last_request_at_ms` from the attempt or earliest message record, and from `sent` for compactions | `version` on the records of the selected requests |
| Claude Code OTLP | Request bounds from `api_request` event timestamps | `app.version` of the selected events |
| Claude Code session events | `first_turn_at_ms`, `last_turn_at_ms` from published turns | `claude_code_version` of the `init` events of the selected turns |
| MiniMax Code | Request bounds from `message.timestamp` | None |
| Antigravity | `first_step`, `last_step` and request bounds from published planner responses | None |
| ZCode | `first_turn_at_ms`, `last_turn_at_ms` from published units | `session.version` |
| OpenCode | `first_seq`, `last_seq` of published assistant messages | `session_v2.version` |
| Copilot | None, null unit and inclusivity | None |

## Confirm a direct import

For an authorized file and destination, supply all three of `--data-repo`,
`--repo` and `--run` to `ingest inspect`. Use the actual Run month on both
commands, especially across a UTC month boundary. Review the returned
`selection` with the range, identity, counts, gaps and redaction result.
Keep it local. For example, for a bounded MiniMax import:

```sh
art --json --data-repo "$data" --repo "$repo" ingest inspect mcode \
  --file "$log" --run "$run" --year-month "$month" --since-ms "$start" --until-ms "$end"
art --json --data-repo "$data" --repo "$repo" ingest mcode \
  --file "$log" --run "$run" --year-month "$month" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

For an import that must still own the active Run, keep `--run` on the
preview and replace it with [`--expect-run`](worktrees.md#guard-a-write-to-the-active-run)
on the write. Keep `--expect-selection` on that write as well. The first
guard checks the worktree pointer and the second checks the reviewed batch.

The preview reads the target Run without creating a producer or reserving
claims. It uses the import projection, including Claude coverage proofs,
prior Codex Desktop admissions and any registered backfill interval.
It returns no selection on redaction failure. Use this flow for the
[explicit imports](imports.md#explicit-imports) and Copilot OTel. Located snapshots,
turn listings, journal probes and the watcher have no direct confirmation.
T3 and Codex process metering still require their own execution evidence.

The confirmation reads the source under the data repository's writer lock.
It binds the canonical file and data root, session and source options,
requested and observed bounds, finalization, dataset, Run, month and the
evidence offered for writing. A change returns exit `2` with
`stale_selection` before appending. An independently invalid source or
destination can fail its own checks first. Review a fresh preview before
retrying. A match grants no permission and bypasses no validation.
Another Run can still acquire the records after preview and cause
`record_owned_by_other_run`.

Growth outside a range is harmless when the selection and its evidence
stay the same. A new in-range request, a result for a selected tool even
after the upper bound, a changed cumulative baseline, or a new usage
revision requires review. A Desktop revision includes its source end
ordinal. [Checkpointed imports](checkpoints.md#resume-a-checkpointed-collection)
bind that ordinal up to the requested end and separately verify the
previously recorded prefix. A different producer alone does not change
the selection.
The JSON receipt echoes the confirmed `selection`. Exact replays write
zero events.
