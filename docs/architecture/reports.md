# Report projections

[Architecture](../architecture.md)

Project task fields, Run details and comparisons from a consistent view of the evidence.

[Task JSON selection](#task-json-selection) ·
[Run Detail Queries](#run-detail-queries) ·
[Work Item Distributions](#work-item-distributions) ·
[Repair and Retry Links](#repair-and-retry-links) ·
[Cohort Comparison](#cohort-comparison)

## Task JSON selection

`TelemetryDb::task_member_summary` computes the primary task and member
union in one read transaction. The CLI selects fields from that result
and slices rows only after computing all totals and warnings. The page
offset indexes the original array. An offset carries no snapshot between
invocations.

To reproduce the output size check, run
`cargo test --locked --test cli_workflow reports::fields::summary_bytes -- --nocapture`.
The test validates both datasets and compares the
[five selected fields](../cli/reports.md#select-task-fields) with full JSON
on each page. The sizes below count stdout bytes in UTF-8, including
the final newline.

| Frozen input | JSON | Minified JSON | Compact | Selected JSON | Minified selection |
| --- | ---: | ---: | ---: | ---: | ---: |
| `first-report`, 2 Runs and 3 warnings | 11,867 | 8,083 | 1,271 | 419 | 297 |
| Synthetic, 100 Runs and 100 warnings | 107,939 | 77,448 | 1,290 | 387 | 275 |

Both reports have zero complete Runs and an unknown token total. The
example proves a lower bound of zero. The larger fixture adds an initial
counter reading and 99 incomplete reviews to the implementation Run.
It proves at least 1,500 tokens. The larger task has fewer distinct gap
reasons in its token metric. Neither selection includes individual
warning strings or Run rows.

## Run Detail Queries

`TelemetryDb::run_details(task_id, run_id)` reads one work item in a single
SQLite snapshot. A full Run ID selects at most one linked Run. An ID that the
work item does not link and an absent ID both give no rows. Without an ID the
result holds every linked Run in ID order. A shared Run keeps its sorted work
item links and its whole measurements.

Harness, start, end and wall time come from the lifecycle records of the Run. A
missing end or wall time stays unknown. Times support comparisons only when the
clocks are comparable. The sum of two Run durations can exceed the elapsed time
when the Runs overlap.

- **`direct`** holds the projected records that are not tree records, including
  the shares of session counters, which are assigned before filtering.
- **`tree_records`** holds only the additional records of that Run marked
  `run_tree`, not its direct records or separately linked descendant Runs. An
  independent subagent request stays here even when its delta adds to the usage
  of a child. Tree evidence alone leaves direct consumption unknown. For totals
  across Runs, use the coverage of the work item.
- **`tokens.exact`** gives each proven amount, and **`tokens.observed`** the
  lower bounds where they differ from the exact fields. Null means unknown and
  zero a measured zero. One known side of input plus output bounds the total
  but does not make it exact. Cache and reasoning counts are already included
  in input and output respectively.
- **`models`** groups evidence by canonical model, effective effort and record
  kind, and counts the records of that kind. Only individual requests that name
  a model and turn records support tokens per group, and gaps still limit their
  precision. A snapshot or summary can name a model without proving who consumed
  the accumulated tokens, so its group has a count and null tokens. The groups
  need not exhaust the usage of the Run.

For example, two independent Runs of 9,000 and 1,000 tokens give a work item
total of 10,000 in either order. The details tell the two allocations apart
without changing the report of the work item.

## Work Item Distributions

`TelemetryDb::task_breakdown` reads the linked Runs, the synchronized PRs and
the measurements in one SQLite read transaction. It shares `task_coverage` with
the work item report. That function passes each projected record to its caller
before the record enters the coverage forest, so all dimensions use the same
snapshot. The [CLI contract](../cli/coverage.md#work-item-breakdown) describes the
denominator, the time fields and the separately linked subtotals.

**Groups.** The forest determines total input and output. A group holds only
direct contributions that survive every interpretation. Subagent requests stay
outside the role and model of the parent. For example, a direct parent amount
of 12, an independent subagent request of 7 and a direct child amount of 7
prove 26. The direct records prove 19 assigned tokens when both groups are
known, and the request itself proves 7 unassigned tokens. If a summary that can
cover the child replaces the request, only 19 are proven overall.

A remainder is never computed by subtracting observed bounds. For an exact
partition, it is the exact total of the work item less the exact assigned sum.
An exact zero assigned to named model requests can stand beside a positive
total that consists entirely of counter readings.

**Timeline.** The timeline sweeps the sorted end points of half-open Run
intervals. Each slice counts once at positive depth and once at a depth of at
least two. Depth above two adds multiplicity to the extra coverage only.
Recorded wall times are checked whether or not the clocks of the Runs are
comparable. Their sum includes every reported value, conflicting ones too. One
inconsistency invalidates the whole interval comparison.

## Repair and Retry Links

[Repair and retry evidence](../cli/compare.md#repair-and-retry-evidence) lives
outside both the immutable Run stream and the replaceable PR snapshot. The
projection holds a derived copy keyed by work item. The copy is resolved
against the same projected requests as Run details, after counters are
recomputed.

A portable reference names a request without copying its native ID: `q_` plus
the full lowercase SHA-256 of the UTF-8 text `art:103:v1`, a zero byte, the Run
ID, a zero byte and the projected request ID.

The writer also stores a binding, a hash of the normalized claim and the
selected facts. Version 1 binds the projected bounds and the candidate amount
before report deductions:

- An explicit zero and an undisclosed reasoning count have distinct bindings,
  even when both show zero.
- A tighter output bound can improve a candidate amount and the subtotal of a
  whole Run without changing the binding, also after a cache rebuild.
- A counter remains indivisible.

Neither hash authenticates external evidence. An explicit rebuild validates the
bindings before it commits. A report can expose stale link IDs without
attributing their amounts.

## Cohort Comparison

The [cohort query](../cli/compare.md#comparing-work-items) binds one validated
manifest to a dataset declaration. It checks times during the normal projection
and holds the transaction through selection and measurement. The manifest stays
in memory. The query retains the original Run links and the ancestor graph.
It separately evaluates [work analysis](members.md#work-analysis) for each group
and the union in the same transaction.

- **Allocation.** A Run with tree records and its descendants form one
  allocation unit, even when their request deltas add up. A unit that crosses
  groups goes into `cross_group`. A unit that reaches outside the cohort, or
  that predates the entry of its work item, goes into `outside`.
- **Traversal.** Allocation and coverage walk the same forest. In a malformed
  parent cycle they start at a member of the cycle, preferring a covering
  summary and breaking ties by Run ID.
- **Coverage.** Coverage is recomputed for each population from the same
  records. Exact totals are withheld for Runs without any covering evidence.
  Explicit usage gaps remain gaps even under a tree reading. Direct diagnostic
  slices exclude tree records.
- **Plan checks.** Models and efforts of tree records stay separate from role
  assignments.

The acceptance clock and the decisions belong to the external snapshot. The
query cannot recover earlier versions of PR records from a mutable data
repository.
