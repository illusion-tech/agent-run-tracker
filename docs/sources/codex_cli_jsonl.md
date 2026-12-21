# `codex_cli_jsonl` (`src/adapters/codex.rs`, `adapter_version = "codex-jsonl-0.3"`)

Reads the JSONL events that Codex CLI writes to standard output:
`thread.started`, `turn.started`, `turn.completed`, `item.started` and
`item.completed`. It recognizes `turn.failed`, `item.updated` and `error` but
takes nothing from them. It shares the command `art ingest codex` with
[`codex_desktop_jsonl`](codex_desktop_jsonl.md).

```sh
art --json ingest inspect codex --file "$log" --execution-id "$exec"
art --json ingest codex --file "$log" --execution-id "$exec"
```

An import takes the whole log. `--from-ordinal`, `--to-ordinal` and `--finalize`
apply only to Desktop logs and are refused.
[Preview](../cli-design.md#preview-identity-and-selection) counts the models of
all `turn.completed` events. The format states no engine version.

## Execution and identity

One thread can hold several executions, `exec` and then `exec resume`, and the
log of each counts its records from 0. The log does not name its execution, so
every import needs `--execution-id` and fails with `missing_execution_id`
without it. Use one stable value for each execution output, and use it again
when that output is replayed or copied. Only its digest is published.

- A record is keyed by the source, the source anchor, the execution and its
  position among the nonblank records. `request_id` and `tool_call_id` are
  `{run_id}:` plus this key.
- The source anchor comes from `thread.started.thread_id`. A log without it
  needs `--source-anchor`.
- `native_item_id` takes no part in the key. Codex uses one `item.id`, such as
  `item_0`, for both `item.started` and `item.completed`, and starts the numbers
  again after a restart.

## Usage

`turn.completed` states the cumulative usage of the session, not of one turn.
The record has `metric_mode = cumulative_snapshot`, `scope = session_total` and
a `CounterStreamKey` of `(source, source_anchor, counter_start_time)`.
[Counter attribution](../architecture.md#63-counter-identity-and-attribution)
derives the usage of a Run from these readings.

- `counter_start_time` is the value of `--counter-start`, `0` by default.
- The upstream thread owns the counter. The Run and the ART session only
  attribute it, so one counter can span Runs and worktrees.
- A thread keeps one counter when the model or the effort changes, so the key
  contains neither. Each request still records its own model.

| Field of `usage` | Field |
| --- | --- |
| `input_tokens` | `input_tokens`, which includes cached tokens |
| `cached_input_tokens` | `cache_read_input_tokens` |
| `cache_write_input_tokens`, or `cache_creation_input_tokens` | `cache_write_input_tokens` |
| `output_tokens` | `output_tokens` |
| `reasoning_output_tokens` | `reasoning_output_tokens` |

The latency of the record runs from `turn.started` to `turn.completed`. An
`effort` in the event is both the configured and the requested effort. A record
without a timestamp has the gap `missing_timestamp`, and a record that upstream
marks as resumed has `missing_initial_baseline`.

**Known limit.** Whether the `turn.completed` totals include compaction calls is
not verified: they were not measured with a compaction
([#150](https://github.com/illusion-tech/agent-run-tracker/issues/150)).

## Tool calls

An item is a tool call when its type is `command_execution`, `mcp_tool_call`,
`file_change`, `web_search`, `tool_call` or `function_call`. An item of an
unknown type is one only when it states a name. Messages, reasoning and plans
are not tool calls.

The status is `failed`, `cancelled` or `timed_out` when the item states
`failed`, `cancelled` or `timeout`, and `succeeded` otherwise. The start comes
from the `item.started` event with the same `item.id`, or without one from the
end.
