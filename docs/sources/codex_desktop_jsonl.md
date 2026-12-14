# `codex_desktop_jsonl` (`src/adapters/codex/desktop.rs`, `adapter_version = "codex-desktop-0.1"`)
`art ingest codex` also recognizes the native JSONL for `openai/codex/desktop`.
Check `ingest codex --help` for ordinal options. Releases before `v0.3.0`
predate this adapter and can silently accept a Desktop log with zero events.

[Session lookup](../cli-design.md#locating-a-session) scans the authorized
`sessions/YYYY/MM/DD/*.jsonl` layout for `session_meta.payload.id` or
`token_usage_record.payload.session_id`, including late evidence. A thread
ID cannot supply missing session evidence. Lookup retains the original
prefix and checks the native records. Preview attributes cumulative usage
using the selected ordinals. Ambiguous usage outside a tool-only range
leaves that range available through both `--file` and `--located-stdin`,
including after an append. Codex CLI remains an explicit file source.

```sh
art --json ingest inspect codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
art --json ingest codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

[Preview](../cli-design.md#preview-identity-and-selection) reports
`session_meta.payload.cli_version` when consistent. The top-level ordinals
describe the entire log. The ordinals under `range` describe only complete
lines inside the selection, including context. Usage summaries add no
requests to `identity.observed_models`.

Use one private session file, including its earlier records. Both bounds are
inclusive. Without bounds the entire session is eligible. Save disjoint
ranges for separate Runs. Positions come from strictly increasing `ordinal`
values. If the entire file lacks ordinals, positions start at zero and count
nonblank records. Never truncate or renumber that file. Preview and import
show the first and last positions in the log, `gap_reasons`, `pending_tools`
and `incomplete_tail`. A blank input or an unfinished turn can yield zero
events. An unrecognized nonempty log or a mixture of CLI and Desktop records
fails before writes.

| Native evidence | Stored data |
| --- | --- |
| `turn_context` | Configured effort and the fallback model for the matching turn. Requested and reported effort and request latency remain `null`. |
| `token_usage_record` | One request delta per distinct response. Prefer its explicit model, recorded as written in `raw_model_id`, including a provider-qualified name such as `openai/gpt-6.2-sol`. Desktop writes one model as `gpt-…` in some records and `openai/gpt-…` in others; records of one response must agree on the model under that rule, and a replay under the other spelling keeps the record's first spelling. Input includes cache reads and writes. Output includes reasoning. Only input and output contribute to total tokens. |
| `event_msg` with `type = token_count` | A cumulative reading of `info.total_token_usage`. The part attributable to the admitted intervals contributes to the Run usage projection. |
| `response_item` | `function_call` and `custom_tool_call` pair with their corresponding outputs by `call_id`, even out of order. The call position selects the tool. Its result may arrive beyond the upper bound. |
| `response_item` with `type = web_search_call` | A search is associated with its native item ID when present. A record without an ID is counted by position. The search action stays private. Its start time is unknown. |
| `event_msg` with `type = mcp_tool_call_end` | Structured completion evidence for the matching function call. `Err` and `Ok` with `isError = true` indicate failure. Details of the result stay private. |
| Other known native tool calls | Local shell, tool search and image generation are counted with the `unsupported_tool_type` gap. Their outcome stays unknown. |

The adapter reads the prefix and later evidence before projecting the
selected interval. Cumulative readings and distinct responses are tracked
separately for all five token fields. When a later reading accounts for
overlapping responses, the adapter can attribute only the remaining growth.
An exact cumulative reading can establish a boundary for later increments.
The session counter spans model changes.

Repeated response records provide evidence for one request at its first
occurrence. That occurrence supplies the fallback context. Later copies can
complete the attribution with explicit model or turn metadata.
Conflicting explicit metadata fails import. A compatible later refinement
updates the request's model and effort in SQLite independently of replay order.
Calls and terminal results are joined before applying the selected call range,
including results that precede their calls in the log.

In a fresh session, a field disclosed later can still use the session's zero
at the start of the log. When a cumulative increase may belong on either side
of a cut, both slices withhold the affected total and keep their independently
observed responses and confirmed cumulative increments. A cache or reasoning
lower bound also establishes a lower bound for its parent field. The parent
uses the largest applicable bound. A summary with an `incomplete_*_tokens`
gap reports its value for that field as an observed lower bound. Each response
contributes its own parent lower bounds before summation. A full interval between
readings retains confirmed input and output growth even with incomplete
responses, after accounting for the response lower bounds already counted.
A reading can catch up to an earlier response after an intervening snapshot.
When an omitted field could explain the growth, a slice must cover that
response as well as the measured interval to claim the full lower bound.
A disclosed parent bounds its omitted subset, so a slice can still credit
growth beyond the possible overlap. The adapter pools the measured growth
across admitted intervals and deducts each possible response overlap once.
A resumed source flags `missing_initial_baseline` where applicable and uses
the same calculation for its shared overlap budget.

On `ambiguous_usage_overlap`, retry with sufficient cumulative evidence and
bounds that contain the affected usage interval. Malformed input and invalid
usage still fail validation. A usable tool-only range can be imported even
when earlier usage has ambiguous coverage. Before appending, the import also
checks usage from the same upstream session across Runs of the target
repository. The session's source anchor identifies it on any path, machine
or producer. If later evidence invalidates a published summary or
the import would count the same usage again, ART rejects the append before
changing any Run record. Preview checks the source evidence. Import also
checks the published records under the repository's Desktop import lock. It
reprojects an earlier Run's original ranges with the new evidence and verifies
that each published exact value still holds and each published lower bound
is still supported. This includes admissions whose entire usage comes from
individual responses. A new summary with only coverage gaps invalidates
previously known request-count coverage. With no prior usage or request-count
claim to invalidate, independent tool records can still be imported.
A response claims one request in its source and Run even when its input and
output token counts are zero. A tool's source and call position identify its
owning Run. The import verifies published counters and response measurements
when a subsequent Run selects only tools as well.

For a given Run and source anchor, each import joins its selected range with the
ranges previously admitted to that Run. A `desktop_usage` record with
`update = "delta"` appends newly admitted ranges and counter measurements.
Measurements retain the source snapshot position and token field as responses
arrive and attribution is recomputed. Zero increases and initial readings
preserve evidence for later imports. A measured flat slice can report zero
observed usage. Earlier attributed credits can be
verified against their original measurement intervals. Records without
`update` supply a full snapshot of admitted ranges and credits. Each revision
includes the net usage and coverage for the resulting union. SQLite
rebuilds use the highest revision for reported usage independently of event
order. This also clears temporary gaps when later evidence explains the entire
snapshot interval. Replaying the same evidence and selection reuses the same
revision. Preview uses the supplied slice, while import can also use the target
Run's earlier admissions.

A Run that declares missing usage or response records leaves task-wide coverage
incomplete. The report preserves observed usage and request counts from recorded
Runs. Timing and tool status gaps preserve independently known token totals.

Keep the same lower bound and source on retries. An unfinished last
JSON line or pending tool can be completed by replaying the growing log.
A tool with a join key stays pending if its output has no structured outcome.
Use `--finalize` on both commands after the log stops growing. Missing
outcomes then produce partial records. A truncated JSON line fails finalized
imports.

Only structured result outcomes can establish tool status. The text of a
result and the call's generation status cannot establish success. Tool
updates at the same native identity count once. A structured outcome
survives a result with no outcome. Conflicting terminal evidence aborts both
preview and import, including results after the bound.
Unknown outcomes use `status = unknown` and appear in `report doctor`. **Upgrade
dataset validators before sharing these records.** The public event JSON Schema
also needs the `desktop_usage` event type and nullable `recorded_at_ms` for
events without a source timestamp. Earlier v1 readers reject this event type
and the unknown tool status. Existing v1 records remain readable.

Native IDs are used locally for correlation. Public event identity uses the
source, the public source anchor and the ordinal. The anchor is a digest of
the upstream session ID, read from `session_meta` or from a response's own
`session_id`, so the session ID itself stays private. A `thread_id` is checked
for consistency but never anchors records, so a late `session_meta` cannot move
responses that a shorter prefix already identified. A log without a session ID
needs `--source-anchor`. Session metadata, account details, messages, call arguments and result
bodies are excluded. Source parse errors omit the raw input and filename.
