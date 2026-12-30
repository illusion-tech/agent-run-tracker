# Codex CLI event JSONL

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Match the execution ID to this invocation. Keep native process metering separate from ordinary replay.

`art ingest codex` reads `$log`: the JSONL events of one `codex exec` or
`exec resume`, with `turn.completed` and item events. A native session file of
Codex Desktop has [its own page](codex_desktop_jsonl.md).

An import takes the whole log. In Codex 0.179.0 a resumed process can
include earlier work in the first reading. Later turns in the same
process are increments. A plain import applies the historical counter
contract. The first positive reading alone supplies no lower bound
without a proven start. This also applies to one turn, older imports
and Runs with a declared runtime. Look for `missing_initial_baseline`.
Check the [verified path](#verified-process-metering) before importing
when you have launch evidence. Leave unresolved work pending.

Choose one stable execution ID for this output and save it as `$exec`. Use it
for every preview and import of the same output, and never for another one, even
in the same thread. Only its digest is published.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --run "$run" --year-month "$month" --file "$log" --execution-id "$exec"
```

`identity.source` must be `codex_cli_jsonl`. The range unit and the engine
version are null. The ordinal bounds and `--finalize` belong to Codex Desktop
and are refused here.

```sh
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --expect-run "$run" --year-month "$month" --file "$log" --execution-id "$exec" \
  --expect-selection "$selection"
```

Codex CLI 0.179.0 counted local summarization but omitted remote compaction
from `turn.completed`, even on resume. Stdout cannot prove full coverage.
ART adds `codex_compaction_unverified` to Runs with CLI readings and reports
observed lower bounds. Do not add a guessed amount or import another source
over the same work.

## Verified process metering

Use only for `openai/codex/cli` when the data repository accepts the
new facts and the capabilities response advertises `process_meter`.
Require independent evidence of the provider instance, root thread,
version 0.179.0, launch and complete output. Keep this evidence local.
Use `unknown` for an unresolved origin. Only a verified new thread can
use `fresh`. A resume needs the immediate predecessor and independent
proof of continuity and prefix inclusion.

Prefer `codex_desktop_jsonl` for a complete, verified native interval.
For stdout first, use the following pair with `$primary` set to
`codex_cli_jsonl`. Keep the same primary throughout the thread.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --harness openai/codex/cli --runtime openai/codex --run "$run" \
  --file "$log" --execution-id "$exec" --primary-source "$primary" \
  --evidence-file "$proof"
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --runtime openai/codex --run "$run" --file "$log" --execution-id "$exec" \
  --primary-source "$primary" --evidence-file "$proof" --expect-selection "$selection"
```

Check `metering` and copy `selection` privately from the preview.
If another Run wins the claim after preview, stop on
`conflicting_host_claim` and verify the owning Run and primary source.
On `invalid_stored_evidence`, check the stored evidence with `art validate`.

For a native file, replace `--execution-id` with inclusive
`--from-ordinal` and `--to-ordinal` in both commands. Supply the
corresponding independent rollout evidence for the same owning Run
and launch. Never type usage into the proof or infer a complete Run
inventory from the log. Only verified omitted remote compactions add
work. They do not increase the resume baseline. Re-preview changes.
Use a task report to check observed and exact request counts separately.
