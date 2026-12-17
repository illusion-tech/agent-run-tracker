# `copilot_otel` (`src/adapters/copilot_otel.rs`, `adapter_version = "copilot-otel-0.1"`)

Reader for the flattened JSON-lines file emitted by
GitHub Copilot's local OpenTelemetry file exporter. It targets the CLI 1.0.125
generation and the App generation (Copilot App 2.103.3, runtime 1.0.126-4),
which write the same flattened `span` and `metric` shape.

```sh
art --json ingest inspect copilot-otel --file <copilot-otel.jsonl>

art --json ingest copilot-otel --file <copilot-otel.jsonl> --run <RUN_ID>

art --json ingest copilot-otel --file <copilot-otel.jsonl> --run <RUN_ID> --session <SESSION_ID>
```

`--session` selects one `gen_ai.conversation.id` from a file that holds
several sessions. The App writes one append-only OTel file across its
lifetime, so it accumulates sessions; the reader still registers exactly one
source session per import. Without `--session` a multi-session file is
rejected, and spans of other sessions are dropped rather than merged.

The probe accepts mixed `span` and `metric` records with the default
`service.name = github-copilot` and instrumentation scope `github.copilot`.
Foreign products and other signal types are counted and ignored.

For `chat` spans it verifies presence of:

- source conversation ID;
- trace/span identity;
- `gen_ai.response.id`;
- interaction and service-request correlation;
- requested/resolved model presence without echoing either free-form value;
- input, output, cache and reasoning token fields;
- end time, finish reason, status and error/cancel evidence.

For `execute_tool` spans, explicit ingest requires
`gen_ai.tool.call.id`. `github.copilot.model_call.span_id` and
`github.copilot.model_call.response_id`, when present, must name the same
canonical request; a tool's parent span alone never creates that relation.
Tool terminal state is operation-specific: end time plus `process.exit.code`,
structured error/cancel evidence or tool span status is evaluated without
requiring a model finish reason. A span that ends without any of that evidence
is `unknown` and reported in `unknown_spans`, never in `error_spans`: the App
writes `status.code = UNSET` for successful non-shell tools such as `grep`,
`view` and `task_complete`, which carry no `process.exit.code`.

The App generation (Copilot App 2.103.3, runtime 1.0.126-4) writes the same
flattened JSONL to one append-only file that accumulates across sessions and
carries several `service.instance.id` values. Its root `invoke_agent` span is
exported only when the invocation ends, so a file captured mid-session holds
`chat` and `execute_tool` spans whose trace has no root yet. Those calls and
tools stay pending, `first_pending_offset` stops the cursor at the first such
span, and the completed invocations of the same file still import.

A subagent invocation is a separate trace whose `invoke_agent` span carries
`gen_ai.agent.name` (for example `explore`) and no
`gen_ai.agent.invocation.root` attribute, with `parentSpanId` pointing at the
parent session's `execute_tool task` span. The App emits no `gen_ai.agent.id`
and no agent instance ID, so `agent_definitions` registers the name and
`agent_instances` stays empty. The parent `execute_tool task` span also carries
`gen_ai.transfer.target.name` and `gen_ai.transfer.mode`.

The output is a sanitized cardinality report. Raw IDs, prompt/response content,
tool arguments/results, paths and raw attribute maps are not printed. Content
attributes are counted so a capture-enabled file is visible as a policy
violation candidate.

Inspect remains read-only. Explicit ingest accepts one complete source session,
requires `--run`, rejects content capture, writes the session's OTel primary
registration atomically, and claims one root `invoke_agent` unit per trace.
`chat` spans become immutable canonical requests. Journal data remains
reconciliation-only. Phase 0's sanitized 1.0.125 fixture is under
`tests/fixtures/copilot-cli-1.0.125/`.

## Recognition

A record is a Copilot OTel record when its resource or instrumentation scope
names GitHub Copilot (`service.name = github-copilot`,
`instrumentationScope.name = github.copilot`). Other products and other signal
types are counted as foreign and ignored, never parsed as Copilot.

An operation is supported when `gen_ai.operation.name` is `invoke_agent`,
`plan`, `chat` or `execute_tool`; anything else is diagnostic only and never
becomes a request or a tool. A request span must carry a conversation ID and a
reproducible span ID, response ID or other stable API-call ID.

## Span hierarchy

```text
invoke_agent
  ├── chat
  ├── execute_tool
  ├── chat
  └── invoke_agent [subagent]
        ├── chat
        └── execute_tool
```

`invoke_agent` establishes the task/user invocation boundary and the main-agent
to subagent relation; it is never written as a per-call fact. `chat` is one
model API call and the source of request facts. `execute_tool` is one tool
execution and the source of tool facts.

## Request field mapping

| OTel evidence | ART field | Rule |
| --- | --- | --- |
| `gen_ai.conversation.id` | `source_anchor` | private correlation; hashed before publication |
| `gen_ai.response.id` / verified `apiCallId` | canonical call alias | strong ID only after the generation proves it is per-call |
| `traceId + spanId` | OTel observation ID | call-key fallback for an OTel primary; names that span only |
| `gen_ai.request.model` | requested model | kept apart from the resolved model |
| `gen_ai.response.model` | resolved model | the actual-model projection prefers it |
| `gen_ai.usage.input_tokens` | `input_tokens` | Copilot input includes cache |
| `gen_ai.usage.cache_read.input_tokens` | `cache_read_input_tokens` | subset of input |
| `gen_ai.usage.cache_write.input_tokens` | `cache_write_input_tokens` | subset of input |
| `gen_ai.usage.output_tokens` | `output_tokens` | includes reasoning |
| `gen_ai.usage.reasoning.output_tokens` | `reasoning_output_tokens` | subset of output |
| span start/end | started/ended/latency | never receiver arrival time |
| `github.copilot.interaction_id` | private grouping evidence | never a call identity on its own |
| `github.copilot.turn_id` | private correlation | the raw value is not published |
| `github.copilot.request.type=compaction` | request | a real model call, never skipped |
| span status / `error.type` / finish evidence | status | see the terminal state table |
| `gen_ai.agent.id` | agent definition evidence | never an instance ID |

Token semantics are `Input::Subsets`: cache read/write and reasoning are
subsets, never extra terms, so they are not added to a total. `uncached_input_tokens`
is saved only when upstream reports it directly, never derived as
`input - cache`.

The counted unit is the API call attempt that the generation proves by trace,
dispatch or accounting evidence. A logical request, a turn and an assistant
message never increase the request count, and one call split across message
chunks still counts once.

## Tool field mapping

| OTel evidence | ART field |
| --- | --- |
| `gen_ai.tool.call.id` | `tool_call_id` / native ID |
| `gen_ai.tool.name` | `tool_name` |
| `gen_ai.tool.type` | `tool_category` |
| span start/end | tool timing |
| span status / `error.type` | succeeded / failed / unknown |
| parent span | invocation hierarchy only |

A parent span proves hierarchy, never that a tool belongs to one particular
`chat`. Tool-to-request association comes from an explicit `toolCallId`, the
assistant `toolRequests`, an API association or verified journal evidence.

These attributes are content and are never read:

```text
gen_ai.input.messages
gen_ai.output.messages
gen_ai.system_instructions
gen_ai.tool.definitions
gen_ai.tool.call.arguments
gen_ai.tool.call.result
```

## Billing fields

`github.copilot.cost`, `github.copilot.nano_aiu`, premium request counts and
the SDK `totalNanoAiu` are never mapped to `cost_usd`. `github.copilot.cost` is
a model multiplier, `nano_aiu` is a GitHub AI unit, and the root
`invoke_agent` and a child `chat` can both carry `nano_aiu`, so summing both
double-bills. The first release ignores billing values; when reconciliation
needs them, a whitelisted number may enter `raw_usage` with `cost_usd = null`.

## Terminal state

A `chat` span and an `execute_tool` span use different inputs. A `chat` uses
the start and end times, `status.code`, `error.type`, `finish_reasons` and
structured cancel evidence. An `execute_tool` uses the end time,
`process.exit.code`, structured error or cancel evidence and the span status;
it never uses a model finish reason, because a tool has none.

| Evidence | ART state |
| --- | --- |
| no end time | pending |
| end time + explicit error | failed |
| end time + structured cancel | cancelled |
| end time + `status=OK` | succeeded |
| end time + `status=UNSET` + a compatible terminal finish reason | succeeded |
| end time + no terminal evidence | unknown |

`UNSET` is neither pending nor automatically success. A "compatible terminal
finish reason" means a non-empty `gen_ai.response.finish_reasons` array, which
the generation treats as a completed generation; it applies to `chat` only.
For `execute_tool`, the success and failure inputs are `process.exit.code`
(zero is success, anything else failure), `error.type`, a structured cancel
flag and the span status, and a missing exit code on a non-shell tool such as
`grep` or `view` is `unknown`, never a failure.

A call counts as **dispatched** when its `chat` span carries a trace and span
identity and an end time, or when an explicit `error.type` or a non-OK status
is recorded. Usage is not part of dispatch: a failed call that was sent still
counts as one request with its usage unknown, while a call that was never sent
counts zero.

The signals are evaluated in a fixed order, so a span that carries several
cannot be read two ways: an explicit error (`error.type` present, or
`status.code = 2`) wins over everything; a structured cancel
(`github.copilot.cancelled` or `gen_ai.cancelled` true) wins next; then
`status.code = 1`, a non-empty `finish_reasons`, or a zero `process.exit.code`
means success; anything else that ended is `unknown`. "Structured cancel
evidence" is one of those two boolean attributes, never a free-text message.
A non-OK status is any `status.code` other than `1`.

## Agent hierarchy

Agent definition, agent instance, agent invocation, model call and tool
execution are separate identities. `gen_ai.agent.id` describes a definition;
an SDK envelope `agentId` describes an instance. One definition can be
instantiated many times in parallel, so the two never merge.

Without instance evidence no instance digest is produced; the record keeps an
invocation-level relation and `instance_attribution=unknown`. A subagent never
creates its own ART Run: it stays tree evidence of the Run that owns the
session.

## Deployment

Local file mode:

```text
COPILOT_OTEL_ENABLED=true
COPILOT_OTEL_EXPORTER_TYPE=file
COPILOT_OTEL_FILE_EXPORTER_PATH=<private-path>\copilot-otel.jsonl
OTEL_INSTRUMENTATION_GENAI_CAPTURE_CONTENT=NO_CONTENT
```

The exporter path is what enables OTel; `COPILOT_OTEL_ENABLED` is the explicit
switch. An enterprise Collector uses the OTLP HTTP endpoint over HTTPS and
keeps capture disabled:

```json
{
  "telemetry": {
    "enabled": true,
    "endpoint": "https://otel-collector.example.com",
    "protocol": "http/protobuf",
    "capture": {
      "identity": false,
      "prompts": false,
      "responses": false,
      "toolArguments": false,
      "toolOutput": false,
      "policyDetail": false
    }
  }
}
```

A Collector routes by `service.name` to one sink per product, so a Copilot
adapter never receives Claude records:

```yaml
routes:
  - match: { service.name: github-copilot }
    output: copilot-art.jsonl
```

Collector routing is not file routing. The official file exporter can put
traces and metrics in one file, and configuration can change the service or
scope name, so the reader skips signals that carry no request fact, rejects or
filters foreign products, supports a verified custom service/scope binding,
and follows file rotation by source batch rather than file name.

## Capture surfaces

For `copilot -p` and an interactive CLI, enable OTel before the session starts.
The `--output-format json` terminal `result.usage` is not a complete token
source, because OTel and the session journal carry more fields.

ACP drives a session but is not a telemetry contract of its own; its lifecycle,
indexing, hook timing and OTel coverage need separate verification and are not
assumed to match plain `copilot -p`.

The SDK path applies only to a session ART or an integration creates and
controls: subscribe before start, collect `assistant.usage`,
`assistant.message` and tool events, persist a private checkpoint, reconcile
with OTel, and query metrics only at final reconciliation. The SDK cannot
attach safely to an already running App session, which uses the OTel or
journal reader instead.

## Hooks

A hook is a trigger, never a data source:

| Hook | Use |
| --- | --- |
| `sessionStart` | establish the private session/worktree association |
| `agentStop` | trigger an incremental preview |
| `sessionEnd` | request a final import |
| `notification` | optional watcher wake-up |

Hook payloads carry prompts, tool arguments and tool results, and tool hooks
lack a stable call ID, so they cannot be joined idempotently. A hook never
publishes, and a hook failure never changes the agent's own result.

## Redaction

The reader uses a field whitelist, never "read all JSON then delete secrets".
Raw JSON, the full attribute map, model messages and tool payloads never reach
a parse error, conflict message, debug log, preview or private checkpoint.

Free-form strings are constrained too: a tool name must be a verified
non-content identifier, a custom model name keeps only its necessary raw value,
`error.type` may stay as a short class name while the message and stack are
dropped, any-value maps are not serialized into diagnostics, and URLs, queries
and headers never reach publication or stderr.

A published record never contains a user prompt, an assistant response, a
summary or `task_complete` text, tool arguments or results, stdout/stderr,
system or developer instructions, absolute paths, host/account/email, tokens,
raw error payloads or URL credentials. `check_public_redaction` remains the
last line of defence, and fixtures carry decoys that are proven absent from
preview, events and reports on both the success and failure paths.

## Coverage

Coverage is never one `Completeness` value. The dimensions are call existence,
per-field completeness, tool terminality, attribution and delivery. The report
separates the observed request count from a request count known complete, and
each field from exact, lower bound or missing.

`Complete` requires a clear task and source boundary, a trustworthy session
interval for the Run, complete enumeration evidence for the selected calls,
per-field exactness or a declared lower bound, a terminal state or declared
cancellation for every selected tool, no unexplained resume or crash gap, no
baseline-less start from a shared session, no duplicate cross-source claim, and
primary-meter delivery evidence over the selection.

`Partial` covers unprovable delivery, an interrupted call, a cumulative
snapshot only, a selected unit or delivery still open, an unknown tool result,
OTel disabled for part of the interval, a runtime version missing fields, and
unconfirmed delivery even when every received record is complete. `Unknown`
covers an unconfirmed task boundary, discontinuous source identity, an
unrecognized session generation and unprovable work-item ownership.

A new gap is unusable until it is wired into `has_declared_usage_gap`, the
coverage projection and the report. A source that stopped growing only closes
the waiting window: it does not prove the historical export was complete and
does not withdraw `otel_delivery_unconfirmed`, a missing call or an attribution
gap.

The session, selected unit, delivery and Run lifecycles are independent. A
session still growing does not block completing an earlier Run's selected
unit, and `--finalize` still means only that the source stopped growing. The
unit start point decides ownership, so a later response, tool or usage still
belongs to the original Run even past the range upper bound.

## Known gaps

| Gap | Existence | Usage | Request count |
| --- | --- | --- | --- |
| `missing_usage` | the call may be known | lower bound | the call count may stay known |
| `missing_response_records` | unknown or incomplete | lower bound | unknown |
| `otel_delivery_unconfirmed` | unconfirmed | lower bound | unknown |
| `interrupted_usage` | one call known to start, attempt and usage incomplete | lower bound or unknown | follows the field contract |
| `uncertain_run_boundary` | boundary unknown | attribution unknown | no exact Run count |
| `session_total_only` | calls not enumerated | aggregate only | unknown |
| `pending_delivery` | more evidence may arrive | provisional | provisional |

## Pending recovery

A cursor that advanced past a commit is not enough for a start or pending
record that has not become a final fact. The watcher re-reads the file each
round and writes public identities idempotently, produces no final fact for an
unfinished chat or tool, and keeps the generation, the committed offset and the
earliest pending offset in private state, advancing only after a successful
commit. A generation change from rotation or truncation resets the offsets, and
a restart re-reads the file and deduplicates against the public claims.

The cursor may commit finished calls and tools but never advances past the
earliest unfinished evidence, so a restart resumes from that watermark and
closes the pending unit with the later completion. A rotated file keeps the
generation and offset that still need re-reading; when the file is gone and the
pending record cannot be rebuilt, the reader reports
`pending_recovery_unavailable` instead of guessing an owner or a terminal
state.
