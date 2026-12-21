# `claude_code_otlp` (`src/adapters/claude_otlp.rs`, `adapter_version = "claude-code-otlp-0.1"`)

The source is `claude_code_otlp`: the log events that Claude Code exports
through OpenTelemetry, imported with `art ingest claude-code-otel`. It is not
the [retired source](claude_code_transcript.md#retired-sources)
`claude_code_otel`, which read flattened records that Claude Code never exports.

## Capture

Claude Code exports nothing by default and writes no telemetry file of its own.
Telemetry is set per process before the session starts, in the shell or in the
`env` of user or managed settings. Claude Code ignores exporter variables in a
repository's `.claude/settings.json`, and Desktop reads them only from settings.
Each Desktop session runs its own engine process, which reads them when it
starts, so a session that is already running exports nothing until its process
restarts.

The source needs log events and the engine version:

```sh
CLAUDE_CODE_ENABLE_TELEMETRY=1
OTEL_METRICS_INCLUDE_VERSION=true
OTEL_LOGS_EXPORTER=otlp
OTEL_EXPORTER_OTLP_LOGS_PROTOCOL=http/json
OTEL_EXPORTER_OTLP_LOGS_ENDPOINT=http://127.0.0.1:4318/v1/logs
```

A local OTLP receiver writes what it receives to a file, and ART reads that
file; an import never listens on a port. Each line of the file is one
`ExportLogsServiceRequest` in the OTLP JSON encoding (`resourceLogs`), the
format that the `file` exporter of the OpenTelemetry Collector writes. The
export protocol can be any that the receiver accepts, since the receiver decides
the file format.

Lines of other signals (`resourceMetrics`, `resourceSpans`) are skipped and
counted in the diagnostics (`skipped_signal_lines`). The metrics
`claude_code.token.usage` and `claude_code.cost.usage` carry one delta per
request but no request identity, so a replayed batch cannot be told from a new
one. Traces are a beta feature of the engine.

Keep the content gates off (`OTEL_LOG_USER_PROMPTS`,
`OTEL_LOG_ASSISTANT_RESPONSES`, `OTEL_LOG_TOOL_DETAILS`,
`OTEL_LOG_TOOL_CONTENT`, `OTEL_LOG_RAW_API_BODIES`): the source reads none of
what they add. Every event also carries account attributes, such as
`user.email`, `user.account_uuid`, `organization.id` and `user.id`, and Desktop
adds `process.owner`, the local user name, to the resource. The adapter reads
none of them, and they enter no identity, digest or record.

## Recognition and engine

A log record belongs to the source when

- its scope is `com.anthropic.claude_code.events`;
- its resource names `service.name` `claude-code` (terminal, `-p` and SDK) or
  `claude-code-desktop` (Desktop); and
- it carries `event.name`, `event.timestamp`, `event.sequence` and `session.id`.

The engine is named by the event attribute `app.version`, which
`OTEL_METRICS_INCLUDE_VERSION=true` adds. The resource's `service.version` is no
substitute: the terminal writes the engine version there, while Desktop writes
its own app version (such as `18.57950.2` beside engine 2.1.337). The supported
range starts at engine 2.1.335, as for the transcript.

An import fails before writes on the first record that breaks one of these
rules:

| Error | Cause |
| --- | --- |
| `unsupported_claude_code_log` | A foreign record. The diagnostic names the line and what is missing or different |
| `missing_session_id` | A record of the source without `session.id`, which `OTEL_METRICS_INCLUDE_SESSION_ID=false` removes |
| `missing_engine_version` | A record of the source without `app.version` |
| `unsupported_engine_version` | A record of an engine older than 2.1.335 |

As for the transcript, `harness_version` is what `art run start` declares, and
an import never fills it from the records.

## Anchor

The anchor is `session.id`. Subagent events carry the `session.id` of their
parent and add `agent_id`. A resumed session (`--resume`) keeps its `session.id`
in a new process, while `/clear` starts a new one in the same process.

A receiver writes every process it serves into one file, so a file may hold
several sessions. An import reads one: `--source-anchor` names its `session.id`
and is required when the file names more than one (`multiple_source_anchors`).
Records of other sessions are not read, and a value that names no session of the
file fails with `source_anchor_mismatch`.

The anchor's digest is taken in the namespace of `claude_code_transcript`, so
the OTel logs and the transcript of one session have the same public anchor. A
session is imported through one of the two sources in the whole data repository
([architecture section
6.2](../architecture.md#62-source-anchor-and-record-identity), one source per
anchor).

## Mapping

| Native evidence | Stored data |
| --- | --- |
| `claude_code.api_request` | One request with status `succeeded`, keyed by `request_id`, else by `client_request_id`. That ID is also `native_event_id`; `native_message_id` stays empty, since the event names no message. `model` is `raw_model_id`, `effort` is `requested_effort` and `duration_ms` is `request_latency_ms`. The request ends at `event.timestamp` and starts `duration_ms` earlier. `cost_usd` is `cost_usd` with `cost_basis = "sdk_estimated"`. |
| `claude_code.api_error` | A request with status `failed` and unknown usage (`gap_reason = "missing_usage"`), keyed by `client_request_id`, else by `request_id`. |
| `claude_code.tool_result` | One tool call per `tool_use_id`, which is also `native_event_id`. `request_id`, when the event states it, names the request record of the session that holds it. Upstream leaves it out when the response had no request ID or no API response produced the call; such a tool has no request, and its `request_id` stays `null`. `success` maps to `succeeded` or `failed`. The tool ends at `event.timestamp` and starts `duration_ms` earlier. `tool_name` is kept as written, `tool_category` is `claude_tool` as for the transcript, and `attempt_count` is 1. |
| `claude_code.tool_decision` with `decision = reject` | One tool call per `tool_use_id` with status `cancelled` and no times: a rejected call has no `tool_result`. |
| `claude_code.tool_decision` with `decision = accept` | Nothing on its own. A tool whose result has not arrived is pending. With `--finalize` it is published with status `unknown`, unless it names a request that is not in the file ([Ranges](#ranges)). |
| `agent_id` on an event | The record is `run_tree`, as an ordinary subagent record of the transcript; without it the record is `run_self`. |
| Other events | Not imported, among them `user_prompt`, `assistant_response`, `compaction` and `subagent_completed`. |

Usage is exact as stated:

| `api_request` attribute | Stored field |
| --- | --- |
| `input_tokens`, uncached input only | `uncached_input_tokens` |
| `cache_read_tokens` | `cache_read_input_tokens` |
| `cache_creation_tokens` | `cache_write_input_tokens` |
| `output_tokens` | `output_tokens` |

`input_tokens` stays absent from the record, as for the transcript
([input categories](claude_code_transcript.md#input-categories)).

- **Query source**: `query_source` is not mapped. Every request counts, whether
  the main loop, a subagent, a compaction or an auxiliary call sent it, so the
  observed totals of a Run can include calls outside its usage
  ([architecture section 3.6](../architecture.md#36-what-a-runs-usage-counts)).
  The values seen so far are listed in the [measurements of the
  transcript](claude_code_transcript.md#requests-in-otel-and-in-the-transcript).
  The metrics group the same requests as `main`, `subagent` and `auxiliary`, so
  no value list is part of this contract.
- **Retries**: the engine retries a failed attempt on its own. An attempt it
  retried writes no event and states no usage, and the `api_request` of the
  attempt that succeeded reports its own `duration_ms` only. In the `-p` session
  behind this contract, a compaction request that took two attempts reported
  11,943 ms, while its span measured 29,138 ms. `api_error` is written once,
  after the engine gives up. An OTel request is therefore one call that the
  engine completed or gave up on, never an attempt. The same session imported
  from its transcript counts more requests, since the transcript also publishes
  [unanswered attempts](claude_code_transcript.md#unanswered-attempts).
- **Requests without an ID**: an `api_request` or `api_error` that states
  neither `request_id` nor `client_request_id` cannot be identified across
  imports. It is not published, the diagnostics count it
  (`unidentified_requests`), and the import of the session's other records goes
  on. Its usage is missing from a Run whose totals are lower bounds in any case.
- **Duplicates**: an OTLP exporter may send a batch again, and a receiver writes
  what it gets. Records with the same identity and the same content are one
  record. Different content under one identity fails before writes with
  `conflicting_record`.
- **Completion**: Claude Code writes `api_request`, `api_error` and
  `tool_result` once they have happened, so every request is complete when it is
  read. A tool is pending while it was accepted and has no result yet, or while
  its request is not in the file ([Ranges](#ranges)).

## Delivery and coverage

Export is asynchronous. The engine batches events and sends them every 5 s by
default (`OTEL_LOGS_EXPORT_INTERVAL`) and at a normal exit. A batch that fails,
or that belongs to a process killed before its export, is lost, and a resent
batch may arrive late or twice. Nothing in a file proves that every event of a
selection arrived.

`event.sequence` proves nothing either. It numbers the events of one process
from 0, but no attribute names the process:

- a process that continues a session after another may begin where the earlier
  one stopped, so a lost first batch leaves the numbers contiguous;
- a process's last batch leaves no hole at all;
- processes of several sessions interleave in one file.

The import checks the numbers on the whole file before it selects a session. It
reports a number that repeats or skips within what looks like one process as a
suspected loss in the diagnostics (`suspected_lost_events`), never as a coverage
verdict.

A Run with OTel requests therefore has the coverage gap
`otel_delivery_unconfirmed`: each request keeps its exact usage, latency and
cost, while the Run's exact totals and its request count stay unknown, and its
totals are lower bounds. The Run does not have the gap
`transcript_unrecorded_calls`, since OTel logs name requests that the transcript
does not record. The measured sessions show that the engine exports every
request it accounts for, not that a given file received them. The gap stays
until upstream evidence ties each event to its process and shows that the export
of that process is complete. An attempt the engine retried stays out of the
totals in any case, as it stays out of the engine's own `cost-state`.

## Measured coverage

The contract rests on two sessions, each captured through a local receiver
together with its transcript and the `cost-state` that the engine wrote when its
process ended:

| Session | Entry | Engine | Work |
| --- | --- | --- | --- |
| `-p` | `sdk-cli` | 2.1.340 | Read two files in parallel, ran a built-in subagent, was resumed four times and compacted once by hand, in five processes |
| Desktop | `claude-desktop` | 2.1.337 | The same work in one new session and one process, compacted once by hand |

All processes of a session wrote one `session.id`, and `event.sequence` had no
gap in any of them.

| Session | Source | Requests | Uncached input | Cache read | Cache write | Output | Cost (USD) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `-p` | OTel `api_request` | 11 | 2,180 | 265,587 | 51,875 | 3,403 | 0.013110 |
| `-p` | `cost-state` (last) | | 2,180 | 265,587 | 51,875 | 3,403 | 0.013110 |
| `-p` | Transcript messages | 10 | 20 | 233,891 | 51,872 | 1,886 | none |
| Desktop | OTel `api_request` | 12 | 2,688 | 916,050 | 84,485 | 5,128 | 0.027354 |
| Desktop | `cost-state` | | 2,688 | 916,050 | 84,485 | 5,128 | 0.027354 |
| Desktop | Transcript messages | 10 | 22 | 726,101 | 84,460 | 2,842 | none |

In both sessions the OTel totals equal `cost-state` in every field and in cost.
The transcript messages omit the compaction request and, on Desktop, a prompt
suggestion. Every other request carries the same request ID and usage in both
sources. The comparison did not include a separate
[compaction log](claude_code_transcript.md#compaction-calls).

The interactive CLI (entry `cli`) has not been compared with `cost-state`, and
it must show the same agreement before the source supports it. A later
measurement on engine 2.1.353 matched its OTel requests with its
[transcript files](claude_code_transcript.md#measured-coverage) only. The
adapter does not check the entry point.

## Ranges

`--since-ms` and `--until-ms` apply as for every source
([Range import](ranges.md)): the whole session is read, and only the selection
is written. A range whose `--since-ms` is after its `--until-ms` fails with
`inverted_range`.

The unit is a request with every tool whose `request_id` names it. Its start
point is the `event.timestamp` of the request, without the reported duration
subtracted, and a tool follows its request whatever its own time. Two states of
a tool without its request are kept apart:

- **No request named**: the event states no `request_id`. The tool is a unit of
  its own, whose start point is its own `event.timestamp`. The absence belongs
  to the event itself, so every copy of the log gives the tool the same start
  point and the same Run.
- **Request named but not in the file**: the tool belongs to no unit yet. No
  range selects it, and its own time never stands in for its request's, so the
  Run it joins does not depend on which part of the log an import reads first.
  Preview and import count it in `pending_tools`, and it is published once an
  import of a file that holds its request selects that request. `--finalize`
  publishes every selected unit in full but does not select such a tool: it
  stays unpublished, and the diagnostics count it (`orphan_tools`).

[Preview](../cli-design.md#preview-identity-and-selection) takes `app.version`
and the request bounds from the selected `api_request` and `api_error` events.
Tools contribute no model, version or request time.

## Coverage proof

The fixture is a recorded `-p` session under `tests/fixtures/claude_code_otel/`:
its OTLP capture, scrubbed of account attributes and of other sessions' events,
and the totals of the last `cost-state` that the engine wrote. The transcript
names local paths and is not kept.

`tests/otel.rs` imports the capture and requires its totals to equal those of
the last `cost-state`, field by field. `cost-state` stays out of every import:
it is the oracle, never a source.
