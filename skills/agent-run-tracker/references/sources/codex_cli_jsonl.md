# Codex CLI event JSONL

`art ingest codex` reads a Codex CLI event JSONL with `turn.completed` and
item events. The adapter treats usage as cumulative. Confirm the stream
starts with this run. A later snapshot may include earlier tasks.

For a dedicated Codex CLI export, choose one stable execution ID for this
`exec` or `exec resume` output and save it as `$exec`. Reuse it for every
preview and replay of the same output, and never reuse it for another
output. Only its digest is published. Inspect first.

```sh
art --json ingest inspect codex --file "$log" --execution-id "$exec"
```

Verify `identity.source = codex_cli_jsonl`. The log represents one
execution. Its range unit and engine version are null. Never apply
Desktop ordinal bounds to this source.

```sh
art --json ingest codex --file "$log" --execution-id "$exec"
```
