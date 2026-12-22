# Codex CLI event JSONL

`art ingest codex` reads `$log`: the JSONL events of one `codex exec` or
`exec resume`, with `turn.completed` and item events. A native session file of
Codex Desktop has [its own page](codex_desktop_jsonl.md).

The usage in the log is cumulative over the whole thread, and an import takes
the whole log. Confirm that the stream starts with this Run. Otherwise a reading
can include the usage of earlier work.

Choose one stable execution ID for this output and save it as `$exec`. Use it
for every preview and import of the same output, and never for another one, even
in the same thread. Only its digest is published.

```sh
art --json ingest inspect codex --file "$log" --execution-id "$exec"
```

`identity.source` must be `codex_cli_jsonl`. The range unit and the engine
version are null. The ordinal bounds and `--finalize` belong to Codex Desktop
and are refused here.

```sh
art --json ingest codex --file "$log" --execution-id "$exec"
```

Codex CLI 0.179.0 counted local summarization but omitted remote compaction
from `turn.completed`, even on resume. Stdout cannot prove full coverage.
ART adds `codex_compaction_unverified` to Runs with CLI readings and reports
observed lower bounds. Do not add a guessed amount or import another source
over the same work.
