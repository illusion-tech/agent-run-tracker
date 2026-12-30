# `codex_cli_jsonl` (`src/adapters/codex.rs`, `adapter_version = "codex-jsonl-0.3"`)

[Source index](../adapters.md#sources) · [Collection steps](../../skills/agent-run-tracker/references/sources/codex_cli_jsonl.md) · [Identity](identity.md)

**Codex CLI** · One complete execution of the CLI event stream. Use an execution ID for the invocation. A resumed thread can have several executions.

Reads the JSONL events that Codex CLI writes to standard output:
`thread.started`, `turn.started`, `turn.completed`, `item.started` and
`item.completed`. It recognizes `turn.failed`, `item.updated` and `error` but
takes nothing from them. It shares the command `art ingest codex` with
[`codex_desktop_jsonl`](codex_desktop_jsonl.md).

An import takes the whole log. `--from-ordinal`, `--to-ordinal` and `--finalize`
apply only to Desktop logs and are refused.
[Preview](../cli/preview.md#preview-identity-and-selection) counts the models of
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

New CLI readings include the corresponding blinded Desktop identity in
`counter_stream.desktop_thread`. It is excluded from stream grouping.
Direct CLI and Desktop usage for one thread cannot be added safely.
Use the verified process meter if both files describe the same work.
See [historical data](../compatibility.md#hosted-execution-declarations)
for readings that predate the alias.

## Usage

### Verified processes

The optional [process meter](../cli/meter.md#verified-codex-process-metering)
reads a whole, closed `exec --json` output with a leading `thread.started`,
one or more completed turns and a separate launch observation.
Only the verified root-thread contract of 0.179.0 is supported. The
execution ID makes a replay stable. It says nothing about the process
origin. A missing or incompatible version, unresolved instance, mixed
thread, incomplete execution, fork, rollback or contradictory response
binding cannot establish this meter. Never use a historical counter
import to force a second measurement through.

- With a verified fresh start, count the first emission in full. In
  the same process, each later completed turn is already a delta. Two
  equal turns count twice. Order comes from the file.
- A resumed process can start with a reading that contains a prefix.
  Subtract the immediate predecessor's raw endpoint once per field if
  continuous and nondecreasing. A verified pure increment needs no
  subtraction. An unknown origin or a missing predecessor leaves
  `missing_initial_baseline`. A decrease isolates the affected field.
  Do not count the unresolved prefix even as a lower bound. Later
  independent deltas still count. A later predecessor triggers a
  fresh projection of its successors.
- For example, turns of 400 and 300 give the first Run 700. A
  continuous resume reading 1,000 gives the second Run 300. Arrival
  order and replay have no effect. No turn establishes a request.
- A native interval requires the same version, launch, root session
  and thread, an exact ordinal range and matching response IDs.
  It replaces overlapping totals with request details. A verified
  omitted compaction adds work only once. A disagreement withdraws
  disputed exact fields and keeps the stronger proven lower bound.
  A response inventory determines request coverage independently.
  Run timing counts each named native request after reconciling all
  launches, including when a predecessor arrives late. The process meter
  supplies no request timestamps. Its requests contribute to
  `observed_requests` and leave `timed_requests` and the span unchanged.
- In the [controlled example](#context-compaction), the CLI endpoint
  stays at 28,336 when native evidence establishes 29,092 of work.
  The next process contributes 31,461 − 28,336 = 3,125. The two
  intervals together establish at least 32,217. An already included
  local summary earns no extra increment.

The guarded path measures usage. Tool outcomes, response terminal
states and provider model receipts require their own evidence. It
never uses a label on the stdout event as a provider receipt.

### Historical counter readings

Without a verified meter, ART treats the usage of `turn.completed` in each `exec` or `exec resume`
output as a reading of the thread counter. It need not cover every model call.
The record has `metric_mode = cumulative_snapshot`, `scope = session_total` and
a `CounterStreamKey` of `(source, source_anchor, counter_start_time)`.
[Counter attribution](../architecture/counters.md#63-counter-identity-and-attribution)
derives the usage of a Run from these readings.

A plain import preserves the reading even when its origin is unknown.
`thread.started` also appears on resume. Its thread ID, an execution ID,
a runtime declaration and an absent or false resume marker supply no
proof of a zero start. ART reports `missing_initial_baseline` for the
uncertain first growth of each field, including on older ledgers.

For example, a first reading of 525 input and 175 output adds zero
to the lower bound. If an earlier reading of 300 input and 100 output
establishes the preceding value in that stream, the later reading
contributes 225 input and 75 output. The earlier prefix remains
unresolved. An observed zero can establish subsequent growth. Choose
[verified metering](#verified-processes) before import when launch
evidence can establish the full first turn or same-process increments.

- `counter_start_time` is the value of `--counter-start`, `0` by default.
  It identifies the stream and supplies no token baseline.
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
without a timestamp has the gap `missing_timestamp`. An explicit upstream
`missing_initial_baseline` marker remains on the raw record.

### Context compaction

Codex CLI 0.179.0 included **local summarization** in `turn.completed` and
omitted **remote compaction v2**. The remote run and a control without
compaction had identical usage and no distinguishing compaction event in
stdout. A subsequent `exec resume` still omitted the same 756 tokens.

For [#150](https://github.com/illusion-tech/agent-run-tracker/issues/150), we
ran the Windows CLI with `exec --json` in an empty directory, an isolated
`CODEX_HOME` and a loopback Responses API stub. These are synthetic counts.
The first response called a tool and the second finished the turn. With a
100,000-token context window, changing `model_auto_compact_token_limit` from
50,000 to 20,000 triggered compaction between them. The provider name
`OpenAI` selected remote v2. The stub answered `compaction_trigger` with a
compaction item and saw it in the next request. With the name `Local` the CLI
instead requested a text summary.

| Reading | Input | Cached input | Output | Reasoning | Input + output |
| --- | ---: | ---: | ---: | ---: | ---: |
| First ordinary response | 25,100 | 8,000 | 111 | 11 | 25,211 |
| Compaction response in either mode | 713 | 103 | 43 | 7 | 756 |
| Second ordinary response | 3,100 | 1,000 | 25 | 5 | 3,125 |
| Control or remote `turn.completed` | 28,200 | 9,000 | 136 | 16 | 28,336 |
| Local `turn.completed` or remote rollout `thread_token_usage` | 28,913 | 9,103 | 179 | 23 | 29,092 |

One more ordinary response with the second response's usage brought the
remote thread to 32,217 tokens. The resumed CLI reported 31,461. Cached input
and reasoning are subsets, so neither is added again.

In this version the [CLI event processor](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/exec/src/event_processor_with_jsonl_output.rs#L691-L749)
sums positive field increments from thread notifications, starting from zero
in a new process. [Local summarization](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/compact.rs#L970-L987)
updates the usage counter. [Remote v2](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/compact_remote_v2.rs#L518-L558)
records the response separately and [recomputes context usage](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/compact_remote_v2_installation.rs#L314)
when installing the summary. This measurement covers those paths and version.

Reports therefore give every Run with an uncorroborated CLI reading the gap
`codex_compaction_unverified`, including historical Runs. The gap means that
stdout cannot prove full coverage. It does not assert that compaction occurred.
Counter attribution, including across Runs, still determines the observed
lower bounds. ART adds no synthetic request or estimated compaction amount.

## Tool calls

An item is a tool call when its type is `command_execution`, `mcp_tool_call`,
`file_change`, `web_search`, `tool_call` or `function_call`. An item of an
unknown type is one only when it states a name. Messages, reasoning and plans
are not tool calls.

The status is `failed`, `cancelled` or `timed_out` when the item states
`failed`, `cancelled` or `timeout`, and `succeeded` otherwise. The start comes
from the `item.started` event with the same `item.id`, or without one from the
end.
