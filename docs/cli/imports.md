# Import a session

[Command reference](../cli-design.md)

Choose a reader and range, then handle unfinished requests and late tool results.

[Explicit imports](#explicit-imports) ·
[Rules of every import](#rules-of-every-import) ·
[Pending records](#pending-records)

## Explicit imports

Each import command reads the file of one source into `--run <RUN_ID>` or the
active Run of the worktree. The page of the source states what the command
reads, what its bounds select, and what preview and import report.

| Command | Source | Options of the source |
| --- | --- | --- |
| `codex` | [Codex CLI](../sources/codex_cli_jsonl.md) | `--execution-id <ID>`, `--counter-start <STR>` |
| `codex` | [Codex Desktop](../sources/codex_desktop_jsonl.md) | `--from-ordinal <N>`, `--to-ordinal <M>` |
| `claude-code` | [Claude Code session transcript](../sources/claude_code_transcript.md) | `--since-ms <MS>`, `--until-ms <MS>` |
| `claude-code-otel` | [Claude Code OTel logs](../sources/claude_code_otlp.md) | `--since-ms <MS>`, `--until-ms <MS>` |
| `claude-code-events` | [Claude Code session events](../sources/claude_code_session_events.md), as `list_events` returns them for a cloud session | `--since-ms <MS>`, `--until-ms <MS>`; no `--finalize` |
| `antigravity` | [Antigravity transcript](../sources/antigravity_transcript.md) | `--from-step <N>`, `--to-step <M>`, `--since-ms <MS>`, `--until-ms <MS>` |
| `mcode` | [MiniMax Code session log](../sources/minimax_code_session_jsonl.md) | `--since-ms <MS>`, `--until-ms <MS>` |
| `zcode` | Usage tables of a [ZCode session store](../sources/zcode_session_store.md) | `--since-ms <MS>`, `--until-ms <MS>`; `--source-anchor` names the session and is required |
| `opencode` | Sessions, messages and parts of an [OpenCode session store](../sources/opencode_session_store.md) | `--from-seq <N>`, `--to-seq <M>`; `--source-anchor` names the session and is required |

All of them take `--file <PATH>`, `--year-month <YYYY-MM>`,
`--producer-id <ID>`, `--source-anchor <ID>` and, unless the table says
otherwise, `--finalize`. For a direct import use
[`--expect-run <RUN_ID>`](worktrees.md#guard-a-write-to-the-active-run) to guard the
active destination or `--run <RUN_ID>` for an explicit target. A stale
expectation stops the command before reading the native log or reserving
a producer. The [Copilot commands](copilot.md#copilot-sources), T3 imports and
verified process metering still require explicit targets. The read-only
preview does not accept `--expect-run`.

`art ingest inspect <adapter> --file <PATH>` previews an import, where
`<adapter>` is the name of the import command. It checks the parsed events for
redaction violations and appends nothing. To confirm a reviewed batch, use
[a target-bound preview](preview.md#confirm-a-direct-import) and pass its `selection`
to the import as `--expect-selection`. Keep the same range and finalization
options. A one-step direct import without that option still reads the current
source and makes no comparison with a previous preview.

**Explicit host context.** With `--file`, pass `--harness` and optionally
`--runtime` to check the selected adapter and the actual detected format
against capabilities. The resulting `identity.harness_id` and
`identity.runtime_id` report declarations only. Without an engine declaration,
the runtime ID stays null. The separate `--located-stdin` handoff still
requires its original harness, sessions root and anchor.

```sh
art --json ingest inspect codex --file "$log" --harness t3tools/t3code/desktop --runtime openai/codex --from-ordinal 10 --to-ordinal 30
art --json ingest inspect antigravity --file "$transcript" --harness t3tools/t3code/desktop --runtime google/antigravity --source-anchor "$session" --from-step 3 --to-step 7
```

For T3, choose a route before importing. An unbound import into a T3
Run fails with `unverified_host_selection`. A Run can record the T3
entry point even when its runtime is unknown.

- Use [the task timeline](t3.md#collect-a-t3-task-across-engines) for Claude
  Code or a switch of root engine. A direct transcript import cannot
  assign requests to a T3 Run.
- The [guarded T3 previews](t3.md#guarded-t3-imports) require an
  explicit Codex App Server session file or Antigravity transcript.
  An `exec --json` stream belongs to the direct Codex CLI path.

**Codex.** Both Codex sources report the `source` they identified. A nonempty
log that is unrecognized or mixed exits with code `2`. A recognized log with no
completed events can succeed. The CLI format rejects the range options and
`--finalize`. [Codex Desktop](../sources/codex_desktop_jsonl.md) states the range,
baseline and pending-tool rules of its logs. For ordinary Desktop imports
check both `native_tools.pending` and `native_tools.unknown`. The selection
counts initiations, even when a replay writes zero events. Read
`outcomes.tools` in the task or Run report for accumulated results.

**Bounds.** Bounds are inclusive and select whole units, as
[Range import](../sources/ranges.md) states. `--since-ms` and `--until-ms` are
Unix milliseconds. They select a request in the transcript, the OTel logs and
MiniMax Code, a turn in ZCode and the Claude Code session events, and a request
group by `PLANNER_RESPONSE.created_at_ms` in Antigravity. Every command rejects
the bounds of other sources. The Claude Code commands reject `--since-ms` after
`--until-ms` (`inverted_range`).

**Claude Code transcript.** Preview and import report `pending_requests`,
`pending_tools` and `pending_tail_only`. The last is `true` when everything
pending belongs to one request that no other request of the file follows, such
as the request that runs the import in its own session. An import also writes a
[coverage proof](../sources/claude_code_transcript.md#coverage-proof) for each
session of the file and counts it in `events_written`. The same import of
content that it already proved writes none. The preview writes nothing and
counts no proof in `events`.

**Claude Code session events.** Preview and import report the same pending
fields, where the open turn of the session is the tail, and four more:
`unreconciled_turns`, `unmatched_turns`, `interrupted_turns` and
`auxiliary_totals`. The
[page of the source](../sources/claude_code_session_events.md#usage) defines them.
The preview takes `--turns`, which lists turns instead of parsing them:

```sh
art --json ingest inspect claude-code-events --file "$events" --turns --since-ms "$run_started_at" --until-ms "$run_ended_at" --previous-ended-ms "$previous_run_ended_at"
```

Here the bounds are the start and the end of a Run, and both are optional.
`--previous-ended-ms` is the end of the Run before it in the same session: a
turn that had begun by then belongs to that Run and is not listed. Only
`--turns` takes it, and other sources reject `--turns`. The result holds
([Ranges](../sources/claude_code_session_events.md#ranges)):

- `turns`, each with `started_at_ms`, `ended_at_ms` (null while the turn is open)
  and `refusal`;
- `since_ms` and `until_ms`, the bounds for an import of these turns;
- `read_before_id`, the cursor of the page to read next, null when the file holds
  them all.

## Rules of every import

- **Producer.** `--producer-id` defaults to a fresh opaque
  `prod_<26-char-ulid>` per `(run_id, adapter, canonical_source_file)`. It is
  stored in `producers.json` beside `config.json`, never in the data
  repository. The producer ID is provenance only. It never enters an event
  identity or counter stream, and a replay under another producer is a
  duplicate.
- **Source anchor.** `--source-anchor` names the upstream conversation, thread
  or session when the log does not. Event identity derives from that anchor,
  published only as a digest, or from native event IDs, so importing a copy
  from another path or machine is idempotent. An anchor that contradicts the
  log fails validation.
- **Replays.** ART compares every event with `<run_id>.jsonl` by
  `ingest_event_id`. It skips an event that is already present with the same
  content (`events_skipped_duplicate`). The same key with different content
  exits with code `2` and changes nothing on disk. The comparison covers
  upstream facts only: it ignores the producer, and a record without an anchor
  matches the same record with one.
- **One Run per record.** Each record belongs to one Run in the whole data
  repository, and so does each upstream message of a per-request delta. A
  record or message that another Run of any dataset holds fails with
  `record_owned_by_other_run`.
- **One file per Run.** A write that would create a Run file while a file of
  the same Run exists in another dataset or month fails with
  `run_recorded_elsewhere`. With an explicit `--run`, check `--repo` and
  `--year-month`. Callers of the Rust library are subject to the same checks.
- **Locking.** Every write holds the ingest lock
  `<data-repo>/.art/ingest.lock`, an operating-system file lock that a crashed
  process releases. A second import waits up to 30 seconds and then fails.
  ART checks the records of other Runs against the rebuildable catalog
  `.art/catalog.sqlite`, which reparses only Run files that changed. The write
  fails when part of the data repository cannot be read. `run start` keeps its
  locks until the pointer is published or the new file withdrawn. The `.art/`
  directory ignores itself and is never published
  ([architecture section 6.8](../architecture/local-state.md#68-local-state-ingest-lock-and-catalog)).
- **Schema version.** A Run file with events of an earlier `schema_version`
  fails with `unsupported_schema_version` before any write and in
  `sync rebuild`. Convert v2 records as
  [architecture section 6.7](../architecture/formats.md#67-schema-version-and-existing-data)
  describes. Collect a v1 Run again from its private log.
- **Errors.** Problems of the input (a missing or contradicting anchor, a
  missing `--execution-id`, records that cannot be parsed) exit with code `2`
  and `kind` `validation`. A file that cannot be read exits with code `1` and
  `kind` `runtime`.

## Pending records

A Claude Code import (`claude-code`, `claude-code-otel` or `claude-code-events`)
into a Run that has not ended records what it left pending. `art run end` and
`art run defer` read these records. ART keeps them per reader, file and range in
`<git-dir>/art/pending/<RUN_ID>.json`, in the Git directory of the worktree that
ran the import. A later import of the same file and range replaces the earlier
record.

- An import into an ended Run, or outside a Git working tree, records nothing.
- Each record keeps the producer and `--source-anchor` of the import, so that
  `finalize` writes the same records. It also keeps the length and SHA-256 of
  the content read, so that `defer` can check that the file still begins with
  it.
- The records hold local paths and are never published. They are removed when
  the Run ends or `art run clear-ended` clears its pointer. `art run defer`
  moves them into the deferred record.

ART writes a record in two steps, both while the import holds the write lock of
the Run:

1. Before the commit, the import reads the file again. If the content is still
   what it parsed, ART marks the record of this selection unconfirmed under a
   new generation, with the SHA-256 of that content. If the mark cannot be
   written, the import stops before it commits.
2. After the commit, ART stores the pending counts for that generation only
   and confirms the record. If that fails, ART prints a warning and leaves the
   record unconfirmed, which `art run end` does not accept as evidence.

A record is stale when its file no longer has the content it was read at:

- An import that reads the file at another content marks the records of the
  other ranges of the file stale until each range is imported again.
- When the file changed after the import had read it, the import still writes
  its events. It then marks every record of the file that was read at other
  than the current content stale, records its own selection as stale if it has
  no record yet, and prints a notice.

An earlier read thus never replaces later evidence, and its selection is never
left out of the check: `art run end` refuses the end until the selection is
imported again.
