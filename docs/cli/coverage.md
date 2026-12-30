# Coverage and breakdowns

[Command reference](../cli-design.md)

Read exact values and lower bounds. Check rework and the distribution of usage.

[Effective coverage](#effective-coverage) ·
[PR rework](#pr-rework) ·
[Work item breakdown](#work-item-breakdown)

## Effective coverage

A partial request or logical tool call makes the effective coverage of its Run
partial in all reports and `run list`, even after `run end` declared complete
coverage. This also applies to existing records.

- Missing input or output leaves that full token total unknown. An omitted
  cache-read, cache-write or reasoning count also leaves its subtotal unknown.
- `observed_input_tokens` and `observed_output_tokens` retain the known
  portions of input and output.
- A missing latency or tool status does not erase measured tokens.

Use `metric_coverage` in JSON for a task, each entry of `report runs`, a
breakdown, a whole-Run comparison slice such as `all.included`, and doctor
for the repository. Compare like selections. A shared Run counts once in a
selection, even when several work items link it. Individual work items
cannot use a shared Run's inventory to establish their own exact counts.
Repeated cumulative readings with ambiguous ownership can prove a joint
increment for the selected group while leaving individual shares unknown.
A comparison's direct-only subsets keep their existing direct amounts.
Use the separate member analysis for revised assignments.

An uncovered Run with no usage reading prevents exact token and cost
totals even if all other Runs are complete. A subtree summary can cover
an empty descendant. Missing Run API readings limit the API total.
For an incomplete comparison selection, duration sums are lower bounds
when measured and unknown otherwise. This also applies to measured zero.

Each metric has `state`, `measured`, `eligible` and a `reasons` map. Only
`exact` and `lower_bound` have a `value`. Zero is a possible value in both
states. `unknown` means insufficient evidence. `not_applicable` means the
metric has no applicable population. Counts describe the observed sample.
They cannot certify that a missing tail is empty. A reason counts the
objects it affects, including distinct absent inventory members. A gap
without a known list counts once per affected Run. Reasons can overlap.
Each Run with an agreed inventory contributes its own missing and unexpected
members, even if another Run has no usable inventory. A repeated claim
for the same absent member counts once. Tree overlap counts affected parents.
For `missing_compaction_response`, count distinct missing responses per Run.
Repeated snapshots or direct Desktop markers naming the same response
contribute one gap. Reimporting the original range can clear a matching
gap even if the response lies outside the range. Its tokens belong only
to a selection that includes the response. If any Desktop sources on the
Run still report a historical gap without response identities, add one
for the Run to the known count. Two known missing responses and one or
more such historical sources give a lower bound of three. Reimport each
original range to replace its source's historical estimate.

The older `request_coverage.gaps` describes the union of selected Runs.
It can report `unexpected_members` only with a consistent inventory for
every Run. If one Run lacks an inventory, inspect
`metric_coverage.requests.reasons` for differences proven in other Runs.

| Metric | Evidence and unit |
| --- | --- |
| `requests` | Distinct identified members. Only an independent inventory can close the population, including an explicitly empty one. |
| `input_tokens`, `uncached_input_tokens`, `cache_read_input_tokens`, `cache_write_input_tokens`, `output_tokens`, `reasoning_output_tokens`, `total_tokens` | Proven token amounts. Sample sizes count usage records. Tree totals and components can have different coverage. |
| `estimated_cost_usd`, `cost_basis`, `cost_by_basis` | Estimated amounts and their evidence. Keep incompatible bases separate. Missing prices do not imply free usage. |
| `tool_results` | Attempts with a resolved observation. A verified nonterminal poll resolves the poll only. Use `outcomes.tools.confirmed` for confirmed terminals of supported attempts. |
| `tool_cumulative_time_ms`, `tool_active_time_ms` | Sum and within-Run union of measured call intervals. A genuine zero interval differs from a missing end. |
| `requests_with_latency`, `request_latency_sum_ms` | Requests with latency and the sum of those measurements. Prefer native latency, then verified planner evidence. |
| `run_api_duration_ms`, `reported_wall_ms`, `reported_wait_ms` | API coverage, declared wall time and explicitly reported known wait, in milliseconds. Do not infer waiting time from gaps between Runs. |
| `harness`, `runtime`, `model`, `provider_model` | Identified Runs, measurements with known runtime, attributable measurements and hosted records with provider-reported model. |

The current `gap_reason` lists a code once. A start declaration of
`pending_tool_result` or `unresolved_tool_results` limits tool results
and times while the Run is open, even when every observed tool has a
result. The latter appears as `unscoped_tool_gap` in the metrics.
For an ended Run,
`end_declaration` retains its end time, completeness, original reasons and
any scoped tool counts. Doctor lists scoped originals in `end_declarations`.
A matching later result can discharge one named attempt. The umbrella
`unresolved_tool_results` remains until all named gaps resolve. A conflict
can reopen it. Missing model responses, unscoped declarations and other
independent gaps survive. A verified result outside an import range can
resolve a reference without contributing its own usage to that range.

For comparisons, read `member_work.analysis.model_quality` on rows with
`member_scope` and `included.model_quality` otherwise. The former follows
the same assigned requests as the comparison amount. The latter always
describes the original whole Runs, as do `included.metric_coverage` and
`included.model_evidence`. Both sample objects show `observed_requests`,
`eligible_requests`, `unattributed_requests`, `excluded` and `by_model`.
Each observed request has at most one exclusion, with missing or conflicting
identity checked first. Divide `succeeded` by `confirmed` within a model
only for a nonzero denominator. This is a request outcome sample. It cannot
establish task acceptance or the success rate of unseen requests. Confirmed
failures stay in the sample. All measured work, including unassigned and
unverified attempts, stays in the appropriate investment totals.

## PR rework

The task and summary reports include `pr_rework`. Each synced PR counts once,
even without a linked Run. The task report selects PRs by their `task_id`; the
summary also includes unassigned PRs of the dataset.

| Field | Meaning |
| --- | --- |
| `zero_round_prs` | PRs with a recorded count of zero |
| `reworked_prs` | PRs with a positive count |
| `unknown_prs` | PRs whose count is `null` |
| `observed_rounds` | Sum of the known counts, or `null` (`n/a` in Compact, `unknown` in Pretty) if none is known. Without a synced PR, the text shows only that fact. |

For a rework rate over known outcomes, the denominator is
`zero_round_prs + reworked_prs`. The rate is undefined if this is zero.

## Work item breakdown

`report breakdown` shows one distribution of a work item and compares the time
intervals of its Runs.

```sh
art --repo "$repo" --data-repo "$data" report breakdown "$task"
art --repo "$repo" --data-repo "$data" report breakdown "$task" --by status --compact
art --json --minify --repo "$repo" --data-repo "$data" report breakdown "$task" --by model
```

- `--by` takes `role` (the default), `harness`, `model`, `status`, `runtime`,
  `agent`, `reported-model` or `all`. The last option includes the additional
  execution distributions when their evidence is present.
- `--same-clock` states, for this query, that the Run timestamps are
  comparable. Give it only after you have verified that. It cannot resolve
  missing intervals or inconsistent measurements.
- Both text formats show every selected group and all distinct warning codes.
  The report holds no transcript. An agent key includes the owning Run ID.

**Runs.** `runs` counts the unique Runs of the work item. `shared_runs` count in
full here and in each linked work item, so deduplicate by Run ID before you
combine work items. `no_commit_runs` and `failed_or_cancelled_runs` can
overlap, and the latter includes aborts. A review without a commit still
contributes.

**Tokens.** `tokens` is exact input plus output under the coverage of the task
report. Cache and reasoning are already included. If the exact amount is
unknown, `observed_tokens` can give a proven lower bound, also when only one
side is known. Pretty marks a bound with `≥` and Compact with `observed_`. Null
means unknown; zero is a measured value.

**Distributions.** Each key under `by` is an independent distribution. Never add
dimensions.

- When exact, `attributed_tokens + unattributed_tokens = tokens`. Otherwise the
  exact split is null.
- The optional `observed_attributed_tokens` and `observed_unattributed_tokens`
  come from disjoint evidence. A difference of lower bounds cannot establish a
  remainder.
- `reason` explains a limit: `no_runs`, `tree_overlap`, `tree_scope`,
  `incomplete_evidence`, `snapshot_only` or `unattributed_records`.
- The optional `attributed_cost` and `unattributed_cost` apply the same rule to
  USD. ART subtracts exact amounts only when the task total and the assigned
  sum share one exact `cost_basis` that is not mixed, without tree overlap or
  missing usage. Otherwise lower bounds and `mixed` splits come directly from
  disjoint evidence.
- Pretty divides an exact group amount by the positive exact task total, which
  includes any unattributed share. Other shares show a dash.

**Groups** are sorted by key.

- Runtime and agent groups count bound measurements. Their keys are the
  engine ID and `<run_id>:<agent_ref>`, respectively. Independent input
  from another agent cannot be assigned by the Run's root declaration.
  Historical work without a binding contributes to the unassigned split.
  The role, harness and status distributions keep their Run-level meaning.
- Groups by role, harness or status count Runs and show the sum and the count
  of reported wall times. An uncovered Run without usage limits the token
  and cost totals of its own groups. Other groups can still have exact
  amounts. A missing outcome keeps a null key and leaves its
  tokens unattributed.
- `--by reported-model` groups a request by the unique provider model
  on its own receipt. `by.reported_model` partitions the original linked
  Run total. Missing and conflicting receipts contribute to the
  unattributed split. Check `member_work.analysis.by_reported_model`
  for corrected membership and separate unknown and conflicting amounts.
  The native model label cannot fill a missing report.
- Model groups count direct records by canonical model, effective effort and
  kind. Only requests that name a model and turn records support assignment; the
  labels of snapshots and summaries carry no token claim. Two snapshots of 9,000
  and 1,000 can give an exact 90%/10% split by role and leave all 10,000
  unattributed by model. ART never allocates Run wall time to models.
- Deltas of independent subagent requests count toward the work item and can
  prove `observed_unattributed_tokens` (`tree_scope`). A tree summary that may
  cover a child still requires an overlap check.

**Rework and retry.** `pr_rework` keeps the PR counts and observed rounds of
[PR rework](#pr-rework), even without Runs. Check the origin of historical zero
counts before you interpret them. Complete attribution remains unproven, so
`pr_rework.rework_tokens`, `pr_rework.rework_wall_ms`, `retry_tokens` and
`retry_wall_ms` stay null. `rework_retry_evidence` states what the
[links](compare.md#repair-and-retry-evidence) of the work item show:

| `rework_retry_evidence` | Meaning |
| --- | --- |
| `no_links_in_run_details` | The work item has no link record. |
| `no_active_links` | Every link is revoked. |
| `stale_selection` | A link selects evidence that is missing or changed, even if other links are measured. |
| `linked_subtotals` | `linked` holds subtotals of the named scopes. |
| `unmeasured_links` | The links state intent without a measured amount. |

**Time.**

| Field under `timing` | Meaning, in milliseconds unless noted |
| --- | --- |
| `reported_wall_ms`, `wall_records` | Sum of the reported wall times and number of reports. The sum is null if there is none or it overflows. A partial sum covers only those reports. |
| `clock` | `single_run`, `caller_confirmed`, `unverified` or `not_applicable`. |
| `union_ms`, `span_ms` | Time covered by at least one Run, and latest end minus earliest start. |
| `parallel_ms`, `overlap_extra_ms` | Time with at least two Runs active, and sum of interval lengths minus the union. Three simultaneous Runs of 10 ms contribute 10 and 20. |
| `gap_ms` | Span minus union. It does not say who was waiting. |
| `unavailable_reason`, optional `conflicts` | An invalid timeline leaves all five interval metrics null. Each wall conflict names the Run, the reported value and the duration from its timestamps. |

The reasons include `no_runs`, `missing_interval`, `invalid_interval`,
`wall_mismatch`, `overflow` and `clock_unverified`. Half-open intervals can
touch, and intervals of zero length are valid. The intervals include waits and
may overlap tool, request, CI and human activity. Overlap does not measure time
saved, and the intervals establish neither delivery time nor acceptance.

**Results.** A valid empty selection succeeds with empty groups and unknown
amounts. Give each option once. Invalid arguments exit with code `2` before any
data is loaded; configuration, cache and query failures exit with code `1`.
Diagnostics on stderr are redacted and stdout stays empty. For all warnings, use
`report task` with `--json`. For the direct and tree evidence behind a group,
use [Run details](details.md#run-details-within-a-work-item).
