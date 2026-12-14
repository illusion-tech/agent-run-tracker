# Codex Desktop native session JSONL

For `openai/codex/desktop`, [locate the session](../locating.md) within
an authorized `sessions` root. Verify the session ID independently of
the thread ID. Keep the complete file for the bounded preview.

`art ingest codex` reads a Codex Desktop native session JSONL. Keep the
whole file private. Select this Run by inclusive ordinal bounds. The prefix
supplies context and the cumulative baseline.

A desktop session file need not match a CLI export. Releases before `v0.3.0`
predate Codex Desktop support. Check `art ingest codex --help` for
`--from-ordinal` before using it.

For Codex Desktop, save the first position of this Run and its last position.
Keep adjacent ranges disjoint. Ordinals start at zero in an unnumbered file
and count nonblank records. Never use a native session ID as an ART identifier.

```sh
art --json ingest inspect codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

Require `identity.source = codex_desktop_jsonl`. Compare
`range.first_ordinal` and `range.last_ordinal` with the saved positions.
The top-level ordinals describe the whole log. The engine version can
come from `session_meta.payload.cli_version`. Check `gap_reasons` and
`usage_summaries` separately from requests. After verifying ownership, import.

```sh
art --json ingest codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

Repeat with the original prefix and lower bound to capture pending tools.
Results after the upper bound can still complete selected calls. Recheck
`pending_tools` and `incomplete_tail`. Use `--finalize` only on a stopped log.
Record partial coverage when evidence is missing. Check that the dataset
validator accepts unknown tool status before publishing.
