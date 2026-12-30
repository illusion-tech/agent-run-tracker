# Codex process metering

[Command reference](../cli-design.md)

Connect a verified CLI process to native responses without counting both sources.

## Verified Codex process metering

For a direct `openai/codex/cli` Run, check for `process_meter` in
`art --json ingest capabilities --harness openai/codex/cli --runtime openai/codex`.
This path covers a complete, independently identified Codex 0.179.0
process on a root thread. It can reconcile its stdout with an exhausted
interval of native response records. It does not enable T3 to import
`exec --json`. Use the [T3 path](t3.md#guarded-t3-imports) for an App Server
launch. The [source contract](../sources/codex_cli_jsonl.md#verified-processes)
explains the two counters and the supported evidence.

Choose one primary source for the whole thread before writing. Prefer
`codex_desktop_jsonl` when a complete native interval is available.
`codex_cli_jsonl` can be primary when collecting stdout first. The
secondary file stays local until the primary is registered for that
launch. Target the owning Run even when evidence arrives during a later
Run. Do not replay a separate, unguarded import against the same work.

Two Runs can both preview the same unclaimed launch. A preview reserves
no records. If another Run claims the launch first, the competing import
returns `conflicting_host_claim` and leaves its destination unchanged.
Check which Run owns the launch before collecting further evidence.

Keep the following synthetic witness outside the data repository.
Replace the identifiers with values from an independently authorized
launch observation. ART checks references and native records. It cannot
authenticate the observer or infer the process version from stdout.

```json
{
  "schema_version": 1,
  "run_id": "<run>",
  "runtime_version": "0.179.0",
  "instance_id": "<provider-instance>",
  "session_id": "<root-thread>",
  "thread_id": "<root-thread>",
  "launch_id": "<process>",
  "evidence": {
    "source": "exec",
    "execution_id": "<execution>",
    "complete": true,
    "start": {"kind": "fresh"}
  }
}
```

Use `fresh` only with proof of a zero start. With an independently
verified handoff use `{"kind":"resume","predecessor_launch_id":"<previous-process>","continuous":true,"prefix_included":true}`.
Set `prefix_included` to false only for a proven pure increment.
Use `{"kind":"unknown"}` when the origin remains unresolved.
Re-preview the same file and launch with the verified origin to fill
that gap. A different confirmed origin or a second successor fails.

For example, to preview and register stdout first, copy the opaque
`selection` from the preview into `$selection` locally.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --harness openai/codex/cli --runtime openai/codex --run "$run" \
  --primary-source codex_cli_jsonl --file "$log" --execution-id "$exec" \
  --evidence-file "$proof"
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --runtime openai/codex --run "$run" --primary-source codex_cli_jsonl \
  --file "$log" --execution-id "$exec" --evidence-file "$proof" \
  --expect-selection "$selection"
```

Add the same `--year-month` to both commands when necessary. For a
native interval, keep the same primary, Run, instance, thread and
launch. Change the file, replace `--execution-id "$exec"` with the
inclusive `--from-ordinal 1 --to-ordinal 2`, and replace only the
`evidence` object with an independent interval observation such as this one.

```json
{
  "source": "rollout",
  "from": 1,
  "to": 2,
  "exhausted": true,
  "requests": [
    {"position": 1, "response_id": "<ordinary>", "coverage": "included"},
    {"position": 2, "response_id": "<compaction>", "coverage": "remote_compaction"}
  ],
  "run_inventory": {
    "started_at_ms": 1000,
    "ended_at_ms": 2000,
    "exhausted": true,
    "response_ids": ["<ordinary>", "<compaction>"]
  }
}
```

The interval must cover all work of this launch, including compactions
and excluding auxiliary calls. `included` covers ordinary responses and
local summarization. Use `remote_compaction` only for a separately
identified call omitted from stdout. Omit `run_inventory` until a
separate upstream enumeration covers the entire closed Run, including
all agents and compactions and excluding auxiliary work. Bind it to
both actual Run timestamps. A list guessed from this file cannot prove
coverage. A later inventory can accompany the same interval on replay.

The preview returns `metering` with opaque meter and launch references,
primary source, native endpoint, observed work, observed request count,
overlap and gaps for this process. Its `run_request_coverage` describes
all observed members of the owning Run after the proposed write.
Reuse the same inputs and selection
for the write. A changed projection, file, witness or conflicting claim
requires a fresh preview. Validation errors exit 2 without appending any
part of the batch. Inspect the final Run or task report for exact counts
and coverage. Never publish the local witness, selection or private IDs.

The process meter projects an unknown model even when a rollout
contains a sampling label. A bound response can receive outcome evidence.
A provider-model receipt is outside this meter's scope and fails with
`conflicting_codex_meter`. The measured tokens stay available. No API
price can be inferred for them.
