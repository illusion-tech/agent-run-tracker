# Task reports and diagnostics

[Command reference](../cli-design.md)

Select fields, page through details and diagnose unresolved commits.

[Reporting & diagnostics (`art report`)](#reporting--diagnostics-art-report) ·
[Output formats](#output-formats) ·
[Select task fields](#select-task-fields) ·
[Task, Summary and Doctor](#task-summary-and-doctor) ·
[Diagnose a rewrite chain](#diagnose-a-rewrite-chain)

## Reporting & diagnostics (`art report`)

| Command | Question it answers |
| --- | --- |
| `report task <TASK_ID>` | What did this work item use? |
| `report summary` | How many Runs, work items and requests does the dataset hold? |
| `report doctor` | Which records need attention? |
| [`report breakdown <TASK_ID>`](coverage.md#work-item-breakdown) | How is the use of a work item distributed over roles, harnesses, models or outcomes? |
| [`report links <TASK_ID>`](compare.md#repair-and-retry-evidence) | Which Runs or requests are linked as repair or retry? |
| [`report compare --cohort <FILE>`](compare.md#comparing-work-items) | How do groups of work items compare? |
| [`report runs <TASK_ID>`](details.md#run-details-within-a-work-item) | What did a Run of the work item use? |

Check the destination first. Queries keep a [local cache](configuration.md#cache-file)
in the data repository. If you choose another one, pass the same verified
`--db <PATH>` to every query. A repeated query is faster while the data is
unchanged, except `report compare`. Each query checks the files again and can
see later records.

### Output formats

Every report has four formats. The three flags `--pretty`, `--compact` and
`--json` are mutually exclusive (exit code `2`).

| Flags | Format |
| --- | --- |
| None, or `--pretty` | Pretty: sections, status symbols and separated thousands. Only Pretty uses color; pipes and `NO_COLOR` disable it and keep the layout. |
| `--compact` | One row per fact, with a fixed label, a vertical bar as separator and named fields. Use it for an agent that reads a summary. |
| `--json` | The full result, indented, unless you [select task fields](#select-task-fields). |
| `--json --minify` | The same JSON object on one line with a final newline. All selected rows, the field order, numbers, nulls and whitespace inside strings are preserved. |

```sh
art --repo "$repo" --data-repo "$data" report task "$task"
art --repo "$repo" --data-repo "$data" report task "$task" --compact
art --json --repo "$repo" --data-repo "$data" report task "$task"
art --json --minify --repo "$repo" --data-repo "$data" report task "$task"
art --json --repo "$repo" --data-repo "$data" report task "$task" --minify
```

The last two commands are equivalent. The CLI never switches formats based on
the terminal width, destination or caller.

- Request JSON on the first query when you need the full work item, all
  warnings or an exact aggregate. For one Run, use
  [Run details](details.md#run-details-within-a-work-item).
- `--minify` without `--json`, with either text flag, or outside `report` exits
  with code `2`. Repeating it across command levels also exits with code `2`
  and reports `argument_conflict` in JSON mode.
- Errors go to stderr and leave stdout empty. Check the
  [exit code](diagnostics.md#5-exit-code-contract) before you parse stdout.

### Select task fields

For the Run count, token bounds and reasons for gaps, start with a small
JSON object. Use the same ART build and a frozen copy of the data for
all the queries below. Each invocation reads the files again.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" \
  --fields total_runs,complete_runs,total_tokens,metric_coverage.total_tokens,uncertain_coverage
```

On the [two example Runs](../../examples/first-report) for `demo` and
`gh:example/widget#42`, the result has `total_runs: 2`, `complete_runs: 0`
and `uncertain_coverage: true`. The exact `total_tokens` is `null`.
The nested `metric_coverage.total_tokens` has `state: "lower_bound"`
and `value: 0`. Its `reasons` include a missing counter baseline.
Zero here leaves the true amount open. An exact zero requires
`state: "exact"`. Neither `unknown` nor `not_applicable` has a value.
See [effective coverage](coverage.md#effective-coverage).

Use one comma-separated list of distinct names, with no spaces. These
are the supported selections. Dotted names keep their enclosing JSON
object. Omitted fields supply no evidence. Selected values retain the
types, precision, nulls and scope of the full report with the same flags.

| Selection | Names |
| --- | --- |
| Work item and Run counts | `task_id`, `total_runs`, `shared_runs`, `complete_runs`, `failed_or_cancelled_runs`, `no_commit_runs` |
| Token and cost amounts | `input_tokens`, `observed_input_tokens`, `output_tokens`, `observed_output_tokens`, `total_tokens`, `estimated_cost_usd`, `observed_estimated_cost_usd` |
| Evidence | `uncertain_coverage`, `request_coverage`, either `metric_coverage` or `metric_coverage.total_tokens` |
| Member scope | `member_work.tasks`, `member_work.total_tokens`, `member_work.gaps` |
| Collections with optional pagination | `runs`, `coverage_warnings`, `member_work.members` (requires `--members`) |

For example, read the first two warnings, find a Run ID, then look up
that exact Run and inspect member assignments.

```sh
art --json --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" --fields coverage_warnings --limit 2
art --json --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" --fields total_runs,runs --limit 1
art --json --repo "$repo" --data-repo "$data" report runs "$task" --db "$cache" --run "$run"
art --json --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" --members --fields member_work.tasks,member_work.members --limit 5
```

Set `run` to the full `runs[].run_id` from the second query. For the
example, the first query also returns this metadata.

```json
{"page":{"field":"coverage_warnings","offset":0,"total":3,"returned":2,"next_offset":2}}
```

Repeat the first query with `--offset 2` for the remaining warning.
Follow `page.next_offset` until it is `null`. A positive `--limit` pages
exactly one selected collection. The zero-based offset defaults to zero.
At or beyond the end the page returns no rows. An empty member list
stays absent as in full JSON, with `page.total` zero when paged.
Without a limit all selected rows are returned and `page` is absent.

Rows follow the original arrays in order. Run rows use Run ID order,
members use storing Run then record ID, and warnings keep report order.
Totals and coverage on every page describe the entire selection. Never
add them across pages. [Additional work items](members.md#member-attribution-and-corrections)
extend only the member union. To read mutable data in one snapshot, omit
`--limit` and `--offset`. Projection limits output size. ART still
computes the task report before selecting fields.

These options require `report task` and `--json`. Unknown, empty, repeated
or overlapping fields, conflicting formats, a missing `--members` for
member rows, invalid limits and offsets, or `--offset` without `--limit`
exit with code 2 before a cache is opened. JSON errors for these options
use `kind: "validation"` and `error: "invalid_arguments"` on stderr.
Stdout stays empty.

### Task, Summary and Doctor

In these three reports both text formats show counts first and then select
examples, the same ones in the same order. A shown fraction counts displayed
items over all items in that collection; follow the details hint for the
complete JSON. Model distributions show the top three entries by count, with
ties broken by name, and list up to two unregistered models separately.

An empty selection does not establish that the data repository is correct.
Compare validation and Run counts against expectations even with exit code
`0`.

**Task** shows up to three Runs and prioritizes failures, cancellations, aborts
and incomplete evidence. Distinct, rare problems come before repeated examples.
Each row keeps the full ID, role, status, effective coverage and gap of its
Run.

- Each displayed Run with a gap counts toward the warnings shown. If a gap
  reason appears only on omitted Runs, a separate warning gives one
  representative Run ID and the number of Runs with that reason, and counts as
  one displayed warning. Other coverage warnings are grouped independently.
  Check `uncertain_coverage` and `coverage_warnings` independently.
- `complete_runs / total_runs` measures Run coverage only.
- A shared Run counts whole under each of its work items. In JSON,
  `shared_runs` counts these Runs, and each entry of `runs` includes `task_ids`
  and `shared`.
- Unknown token totals are `null` in JSON and `unknown` in text.
- Keep request records, turn records, cumulative snapshots and Run summaries
  apart. `turn_usage_records` counts the usage of one model in one turn.
  `single_model_requests` remains a record count. For tasks with T3 Runs,
  top-level `request_count_known` follows the independent proof. Other
  tasks keep its legacy record-based meaning. A shared Run inventory
  cannot close an individual task. Use `request_coverage` for distinct requests
  in task and breakdown totals, individual Run details, comparison slices,
  repository summary and doctor reports, and Codex, Antigravity or explicitly
  contextualized previews. Its `observed_request_count` counts
  identified members. `exact_request_count` stays null without independent
  coverage evidence and its nested `request_count_known` is true only for a
  non-null exact count. See [membership gaps](../architecture/requests.md#37-request-membership).
- Review [outcomes and retries](evidence.md#request-outcomes-and-retries) separately from
  Run status and token coverage. Later evidence regroups existing work.
- The API time of a Run is an aggregate in milliseconds. Tool attempts, logical
  calls, cumulative time and active union time have distinct fields.

**Summary** counts each Run once.

- `complete_runs` counts Runs of complete coverage, and `lower_bound_runs` those
  that miss nothing but lower bounds, as Doctor defines them. No Run counts in
  both.
- `total_tasks` counts distinct nonempty work items across Run links and synced
  PRs.
- `total_requests` sums the records in `model_effort_requests`. These can
  include snapshots and turn records, so the displayed count of model records
  alone cannot establish the actual request count.

**Doctor** counts items, which can overlap on one Run, and shows up to two
examples per category. Check every array even on success. In the Compact format,
the `Doctor` row holds `items` and the counts in the third column:

| JSON field | Content | Compact | Item |
| --- | --- | --- | --- |
| `completeness_gaps` | Runs that are not complete and miss more than lower bounds | `coverage` | Each |
| `lower_bound_runs` | Runs that miss nothing but lower bounds | `lower_bound` | No |
| `open_runs` | Runs without an end that started more than a day before the report, with `started_at_ms`, such as a deferred Run that nobody closed with `art run finalize` | `open` | Each |
| `unresolved_commits` | Commit links without a landed commit, with the full original OID | `unresolved` | Each |
| `missing_rework_rounds` | Synced PRs whose rework count is unknown | `missing_rework` | Each |
| `unregistered_models` | Model names that the registry does not hold | `unregistered` | Each |
| `unpriced_models` | Models without a pricelist entry, omitted when empty | `unpriced_models` | Each |
| `unpriced_missing_timestamp_requests` | Requests without a timestamp to select a price | `unpriced_missing_ts` | One if above 0 |
| `unpriced_before_pricelist_requests` | Requests before the first effective date of their model | `unpriced_before_pricelist` | One if above 0 |
| `unpriced_missing_rate_requests` | Requests that need a rate the pricelist lacks, with the details in `unpriced_missing_rates` | `unpriced_missing_rate` | One if above 0 |
| `unpriced_incomplete_usage_requests` | Requests whose usage is too incomplete for an exact price | `unpriced_incomplete_usage` | One if above 0 |
| `art_pin` | Comparison with the [pinned release](setup.md#pinned-release) | `Pin` row | One unless `matched` or `absent` |
| `registry_version`, `pricelist_version` | Versions of the bundled registries and pricelist | Same names | No |

- **Lower bounds.** A Run that is not complete belongs to `lower_bound_runs`
  when it was ended as `complete`, or as `partial` with a gap reason, and when
  every reason of its effective coverage is
  [`codex_compaction_unverified`](../sources/codex_cli_jsonl.md#context-compaction),
  `transcript_unrecorded_calls`,
  `otel_delivery_unconfirmed`,
  [`unseparated_turn_usage`](../sources/claude_code_session_events.md#usage) or
  `uncollected_tail`, with the
  `missing_response_records` that `uncollected_tail` qualifies. A Run ended as
  `unknown`, or as `partial` without a reason, stays among the gaps. Reasons
  are read as recorded, also those of a [restored Run](end.md#restore-a-run). The
  affected usage totals are lower bounds. The Run needs no action.
- **Transcript checks.** `coverage_checks` of a Run in either array names the
  checks that its
  [coverage proofs](../sources/claude_code_transcript.md#report-rule) miss, in
  order, when its Claude Code transcript requests keep
  `transcript_unrecorded_calls`. It is omitted when empty. The text formats
  show up to two examples under `Transcript checks`, grouped by the checks they
  miss. These count as no item.
- **Commits.** An unresolved commit without a recorded reason has an unknown
  cause. A link that an earlier release recorded with an abbreviated OID
  resolves only to the one commit of all PR records that starts with it, and
  only when the `Agent-Run:` trailer of that commit names the Run of the link
  or the link names the PR of that commit
  ([architecture section 5](../architecture/commits.md#5-deterministic-rebase-sha-backfill-git_syncrs)).
  Otherwise its reason is `abbreviated_oid: no single PR commit attributed to
  this Run or to the linked PR starts with it`.

### Diagnose a rewrite chain

Suppose one Run linked A, B and C. The final PR commit C landed, but the
supplied chain A → B → C failed verification. `art --json report doctor`
lists A and B separately in `unresolved_commits`. Both show the same
candidate. The entry for B can look like this.

```json
{
  "run_id": "run_01m909mq86pspgg5e6rbqfn55g",
  "original_oid": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "pr_number": null,
  "unresolved_reason": "rewrite_conflict",
  "rewrite_candidates": [
    {
      "pr_number": 175,
      "first_oid": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "final_oid": "cccccccccccccccccccccccccccccccccccccccc",
      "chain_reason": "rewrite_conflict"
    }
  ]
}
```

- **No candidate.** ART omits `rewrite_candidates`. For `unmapped_commit`,
  check whether the commit survived the rebase before supplying evidence.
- **Failed chain.** The inner `pr_number` identifies the PR containing
  the evidence. The outer `pr_number` still belongs to the link.
  `chain_reason` covers the whole path. It cannot tell whether A → B or
  B → C conflicted. Inspect the original history and the recorded
  `commit_rewrites` before correcting the chain.
- **Verified chain.** A successful mapping leaves no unresolved entry for
  these links and counts once in the Run. If Git verified the chain but the
  current dataset blocks it, `chain_reason` is `null` and
  `projection_reason` explains the obstacle. This optional field can also
  accompany a stored failure when the current diagnosis differs.

An independent link reason takes precedence. Otherwise, a single candidate
supplies the current reason and multiple distinct explanations yield
`rewrite_ambiguous`. JSON lists all distinct candidates in PR and endpoint
order. Text and Compact show up to two per displayed link, with 12-digit
OIDs. Candidates add no doctor items. Rebuilding from the same records
requires neither Git objects nor changes to published Runs.
