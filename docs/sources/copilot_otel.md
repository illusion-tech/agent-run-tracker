# `copilot_otel` (`src/adapters/copilot_otel.rs`, `adapter_version = "copilot-otel-0.1"`)

Reader for the flattened JSON-lines file emitted by
GitHub Copilot 1.0.125's local OpenTelemetry file exporter.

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
