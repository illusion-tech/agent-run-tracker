# Request evidence and outcomes

[Command reference](../cli-design.md)

Reconcile independent evidence with existing requests, tool calls and retry edges.

## Independent request evidence

Use `art ingest evidence` with one authorized local export
for an existing T3 Run. A verified Codex CLI process meter also supports
outcomes on its bound thread and native requests. Keep the export outside
the data repository. Specify the dataset, data repository and Run.
For a different UTC month add the same `--year-month YYYY-MM` to both
commands.

```sh
art --json --repo "$repo" --data-repo "$data" ingest evidence \
  --run "$run" --evidence-file "$export"
# Review the observation, projected_run and local selection before appending.
art --json --repo "$repo" --data-repo "$data" ingest evidence \
  --run "$run" --evidence-file "$export" --expect-selection "$selection"
```

The first command is read-only. `projected_run` predicts the Run's
membership, outcomes, routing differences, provider conflicts and disputed usage
fields after the proposed observation. It excludes other Runs and any
allocation across work items. The writer checks the export, destination
and held records again under the ingest lock. A changed selection needs a
new preview. Replaying the same observation preserves the first registration
time. Keep the selection token local.

**Complete inventory.** This synthetic example continues the two [launch
examples](launches.md#import-a-verified-launch). The source must independently enumerate the entire closed
Run across all agents and compactions, excluding auxiliary calls such as
title generation. Verify the provenance, scope and exhaustion upstream.
ART cannot authenticate the supplier or extract a complete list from T3.
Never copy the selected usage rows into an inventory. Without such a source,
leave the exact count unknown.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "observation": {
    "source": "upstream_run_inventory",
    "inventory_id": "ledger-1",
    "root_host_thread_id": "host-A",
    "started_at_ms": 1796351900000,
    "ended_at_ms": 1796352000000,
    "scope": "all_agents_and_compactions_without_auxiliary",
    "total_requests": 2,
    "exhausted": true,
    "entries": [
      {"runtime_id":"openai/codex","instance_id":"provider-A",
       "session_id":"session-A","thread_id":"session-A","response_id":"response-A"},
      {"runtime_id":"google/antigravity","instance_id":"provider-B",
       "session_id":"transcript-B","step_index":3}
    ]
  }
}
```

Supply exact Run start and end times. The root must agree with other
evidence. Entries must be unique and match `total_requests`. The list
can arrive before the native records. It never creates a request or usage.
Only matching sets prove the exact count. An explicit empty inventory
proves zero until a new request contradicts it. Incompatible inventories
retain a conflict. A matching count alone cannot close the gap.

For a verified upstream correction, give the new complete inventory
its own `inventory_id` and add `"supersedes": "previous-inventory-id"`
to the observation. The previous inventory must already cover that Run.
Independent lists remain active. Never edit a list in place, infer a
revision from its timestamp, or silently select the list that matches.

**Response receipt.** Use only the allowlisted fields below from an
independently obtained [OpenAI response object](https://developers.openai.com/api/reference/resources/responses/methods/retrieve).
Do not supply a full API response. Verify the provider instance and native
session and thread from the associated execution. The receipt must match
an existing bound Codex response on all four identifiers. A missing member
must be imported first. Antigravity has a separate [model-only
receipt](members.md#work-results-and-handoffs).

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "observation": {
    "source": "openai_responses",
    "instance_id": "provider-A",
    "session_id": "session-A",
    "thread_id": "session-A",
    "response": {
      "object": "response",
      "id": "response-A",
      "model": "gpt-6.2-astra",
      "usage": {
        "input_tokens": 300, "output_tokens": 100, "total_tokens": 400,
        "input_tokens_details": {"cached_tokens": 80},
        "output_tokens_details": {"reasoning_tokens": 20}
      }
    }
  }
}
```

Include a status, a model or at least one usage field. Omit unavailable fields.
An optional total requires both input and output and must equal their
sum. A repeated value counts once. Explicit zero is evidence. Conflicts
withdraw only affected exact values and their dependents. A receipt
cannot change the number of requests or justify a second meter.

For bound requests, `model_evidence` in task, runs, breakdown, compare
and doctor reports groups the same calls separately by `configured`,
`requested` and `provider_reported`. Never add the three views together.
The [Codex reader](../sources/codex_desktop_jsonl.md) identifies the first
two layers on versions 0.179.0 and 0.180.0. Check
`guarded_import.sampling_versions`. `binding.sampling` in a guarded preview
shows registered names only. A difference between the requested and
reported names after canonicalization counts toward `routing_differences`.
The provider report cannot establish internal service routing. A missing
or conflicting report keeps the model cost group unassigned and blocks
reference pricing for that call. Check `usage_conflicts` by field.
The original request labels remain available in `effort_distribution`,
`observed` and `plan_deviation`. Compare older cutoffs with frozen files.

## Request outcomes and retries

For a guarded Antigravity launch with tools or missing status, use the
same launch fields as above with `schema_version` set to `2`. The version
belongs to the private launch file. Select the planner's step even if the
matching results arrive after the upper bound. Review
`binding.outcome_observations`. Set `ordered_tool_results` to `true` only
when the source guarantees that consecutive anonymous results form an
ordered prefix of the calls. See [the pairing rules](../sources/antigravity_transcript.md#guarded-planner-outcomes).
Repeat preview and import with `--finalize` after checking the source
has stopped. Later terminal evidence still belongs to the original Run.

For later native usage on the same version 2 step, repeat the guarded
preview with the updated transcript. Inspect `binding.usage_observations`.
An independent reading requires no extra fields. When the source
explicitly corrects an earlier reading, the matching entry in `requests`
can include `"usage_revision": {"sequence":1,"replaces":"native"}` for
the original, or `"usage_revision": {"sequence":2,"replaces":{"observation":"ID"}}`
for the opaque `id` of a prior usage observation. Use the source sequence
and include every formerly disclosed counter in the native reading.
Without upstream revision evidence leave conflicts visible. Never
put counters in the launch file.

If an observed attempt still has no confirmed terminal, first seek a
matching result. To close with that gap use
`art run end --expect-run "$run" --status succeeded --completeness partial --gap-reason unresolved_tool_results`
when the work succeeded. Choose the actual work status. Include separate
reasons for missing model responses. An unresolved tool can later be
confirmed by importing into its original Run, even after handoff. Inspect
`runs[].end_declaration` for the original decision and `metric_coverage`
for what the evidence can prove now.

For a Codex receipt add `status` inside `response`. For a metered direct
CLI Run supply only `object`, `id` and `status` against a verified native
response. The model and usage supplements above require a hosted
request. The values `completed`, `failed`, `cancelled` and `incomplete`
supply a terminal. `in_progress` and
`queued` remain pending. Other values supply no known terminal. A receipt
with only `object`, `id` and `status` can update the result without changing
usage or the provider model.

For a separate tool observation, use the same `ingest evidence` envelope
and replace its `observation` with a minimal projection such as this one.

```json
{
  "source": "codex_tool",
  "instance_id": "provider-A",
  "session_id": "session-A",
  "thread_id": "session-A",
  "tool": {
    "call_id": "call-A",
    "attempt_id": "attempt-B",
    "previous_attempt_id": "attempt-A",
    "response_id": "response-A",
    "result": {"status": "failed", "exit_code": 1, "started_at_ms": 100, "ended_at_ms": 110}
  }
}
```

To supplement a guarded native Codex attempt, use the original `call_id`
(or stable item ID), `attempt_id: "native"` and the same instance, session
and thread. Omit `response_id` for that unlinked attempt. A distinct retry
needs a new attempt ID and `previous_attempt_id` pointing to its predecessor.
Never introduce another label for the same execution.

Omit `previous_attempt_id` for the first attempt or when the previous
attempt is unknown. A later submission can supply this relation on the
same attempt. An optional `retry_reason` uses the reasons listed below.
The optional native `ordinal` is a private locator only. Omit `response_id`
when there is no proven request association. Keep the association
consistent across attempts. Use the original thread and stable
native keys on every replay. Omit `result` while waiting and repeat the
same attempt with the result when available. Export no command, arguments,
output, path or message. A time interval alone cannot prove success.
These projections require a verified thread in the Run. An ordinal or
a matching label cannot establish that identity.

For a request retry, replace `observation` with a record like the one
below. Both endpoints must already exist in the same Run. Use only an
explicitly verified relation. A failure followed by a success is insufficient.

```json
{
  "source": "request_retry",
  "previous": {"runtime_id": "openai/codex", "instance_id": "provider-A", "session_id": "session-A", "thread_id": "session-A", "response_id": "response-A"},
  "next": {"runtime_id": "google/antigravity", "instance_id": "provider-B", "session_id": "transcript-B", "step_index": 3},
  "reason": "provider_error"
}
```

Allowed reasons are `provider_error`, `timeout`, `cancelled`, `incomplete`
and `explicit_retry`. Keep Run redos in `sync links`. In `report task`
inspect `outcomes.retries` for distinct request retries, verified tool
retry edges and linked Run redos. The intersection and
union count tokens once per comparable request. Missing links or
indivisible amounts leave those fields null. `report runs` and
the request outcome preview show only within-Run retry evidence.

Read `outcomes.requests` for the count and token amounts in each status
group. `outcomes.success_rate.denominator` counts confirmed terminals. Unresolved
or conflicting requests and incomplete request coverage limit the result
to a sample. A zero denominator gives a null rate. Neither request success
nor a tool result establishes delivery or acceptance.

`outcomes.tools` covers the new scoped observations. Check
`unresolved_results`, `timed_attempts` and `timing_conflicts` before
interpreting elapsed time. Only consistent intervals contribute to the
observed sum. A measured zero remains zero. With no verified interval,
`cumulative_ms` is null. Top-level task tool totals also include historical
tool records. Historical defaults supply no terminal evidence.
