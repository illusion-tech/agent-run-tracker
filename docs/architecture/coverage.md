# Usage bounds and aggregation

[Architecture](../architecture.md)

Combine counters, deltas and nested Run summaries without double counting.

[3. Deduplication & Aggregation Rules](#3-deduplication--aggregation-rules) ·
[3.1 Cumulative Counter Streams (`counter.rs` + `store.rs`)](#31-cumulative-counter-streams-counterrs--storers) ·
[3.2 Usage Bounds & Parent/Child Scopes](#32-usage-bounds--parentchild-scopes) ·
[Usage Bounds](#usage-bounds) ·
[Order of Merging](#order-of-merging) ·
[Coverage of the Run Tree](#coverage-of-the-run-tree) ·
[Cost and API Duration](#cost-and-api-duration) ·
[Per-metric coverage](#per-metric-coverage) ·
[Coverage Precision Checks](#coverage-precision-checks)

## 3. Deduplication & Aggregation Rules

### 3.1 Cumulative Counter Streams (`counter.rs` + `store.rs`)

A record with `metric_mode = cumulative_snapshot` is a reading of an upstream
counter. It carries a `CounterStreamKey`, a 7-tuple that names the counter
([section 6.3](counters.md#63-counter-identity-and-attribution)).

`TelemetryDb` keeps every raw reading in the SQLite table
`counter_observations`. After each batch it recomputes the shares of the
affected streams with the attribution model of section 6.3 and writes back only
the shares that changed.

**Equivalence invariant.** Incremental ingestion across process restarts
produces exactly the same token shares and the same `TaskSummary` as a clean
`art sync rebuild` from JSONL.

### 3.2 Usage Bounds & Parent/Child Scopes

Reports read usage from the projection. The Codex Desktop adapter pairs tool
calls and reconciles token counts while it reads the private source, and writes
only the selected deltas, so a rebuild needs no part of the private session.
For all reports, the `run_coverage` query combines the gaps that a Run declares
with the distinct gaps of its requests and tools. A connection can reuse the
prepared statement. Each execution reads the current evidence.

Before narrowing a report to a work item, ART checks the whole projection for
Claude Code transcript requests and coverage proofs in the same read snapshot.
Either can exist alone. A proof from another Run can settle an earlier gap.
When either input exists, the query computes the checks once for both the
coverage decision and the named diagnostics. Only when both inputs are absent
can the query use an empty set of checks. All other source rules still apply.

#### Usage Bounds

Each token field is a range (`usage::Bounds`): an exact value when the evidence
proves one, and a proven lower bound for what the evidence discloses. A missing
field stays unknown (`null` in JSON, `n/a` in text) unless other evidence
proves its value.

Records hold only what upstream discloses; an adapter never derives a field.
When the records of a request disclose more than its final usage, the request
keeps those values in `observed_usage`, field by field and as lower bounds
only. So does a record of a turn whose usage is only known to be at least that
of its main loop
([`claude_code_session_events`](../sources/claude_code_session_events.md#usage)).

How the input fields constrain each other depends on the source, which declares
it once (`usage::Semantics::of`):

| Semantics | Sources | Constraint |
| --- | --- | --- |
| Partition | Claude Code (transcript, OTel logs and session events), MiniMax Code | Input is exactly uncached input plus cache reads plus cache writes, whether or not a record discloses all three. Three exact categories force the total. The total and two exact categories force the third. The known categories add up to a lower bound of the total. |
| Subsets | Every other source, such as Codex, Antigravity and [`zcode_session_store`](../sources/zcode_session_store.md) | The categories are parts of input that may overlap, so only the largest one bounds the total. |

Two constraints hold for every source:

- Reasoning tokens are a nonnegative subset of output. An exact output of zero
  proves zero reasoning tokens, even when the source omits that field. A lower
  bound of zero alone gives no such guarantee.
- A part is exact when its lower bound fills what its exact whole leaves it:
  reasoning that reaches the exact output, or a category that reaches the exact
  input total. In a partition, a category is also exact when it reaches the
  total less the lower bounds of the other categories.

`Bounds::close` applies the constraints in two steps:

1. `Bounds::project` runs after counter attribution. It applies the constraints
   of the source, raises lower bounds and withdraws exact values that the
   evidence contradicts.
2. `Bounds::for_report` infers zero reasoning from an exact output of zero. In
   reports it also applies the output ceiling of an eligible resumed reading
   ([First Growth of a Resumed Counter](counters.md#first-growth-of-a-resumed-counter)).

Both steps apply to each share before shares are added, so a field omitted on a
zero-output share does not hide the known reasoning of another share. Cached
shares and Desktop summaries follow the same rule. Counter attribution uses
disclosed fields only, and the original observations keep the fields that the
source disclosed.

#### Order of Merging

Usage is merged and closed at four levels, each on the result of the one
before:

1. A record keeps what it discloses.
2. A counter share merges disclosed values, detects conflicts among them and is
   then closed once.
3. A session weighs its tree records against its own records.
4. A Run adds its sessions and weighs them against its children.

Every level keeps the closed range, lower bounds included, not only the
conflicts it finds.

Evidence never lowers a bound. More records, an anchor for a record that had
none, or a record that states only a cost never lower an observed value; they
can only withdraw exact values. A record that states only a cost is no evidence
about tokens.

#### Coverage of the Run Tree

A Run contributes its `run_self` records and its independent subagent requests.
A `run_tree` record is an independent request when all of these hold:

- its decoded native key names one request or one attempt;
- its kind is `request` and its metric mode is `delta`;
- it has no missing baseline.

Any other `run_tree` record may cover descendants. Ingestion has already
settled record ownership and replay.

- **Alternatives.** Descriptions that may refer to the same usage are
  alternatives. For each field, coverage takes the largest of their lower
  bounds, which every legal interpretation meets or exceeds. An exact value
  needs a description that is complete on its own. A summary of zero cannot
  lower the bound. Coverage never uses record times to decide which usage a
  summary includes.
- **Runs.** The usage of a Run is its independent usage plus the sum of its
  children. If a subtree summary could cover the children, the independent
  usage still counts once, and for each field the larger of the summary and the
  children's lower bounds is added to it. Such an overlap can produce
  `partial_subtree_coverage` and leaves the complete value unknown. Without
  evidence below the Run, the summary stands on its own beside the independent
  usage.
- **Missing records.** Every field of a Run's tree is unknown when the Run
  declares missing usage records, holds records of a retired source (section
  6.7), or has a gap of `missing_compaction_response`, `codex_compaction_unverified`,
  `transcript_unrecorded_calls` or `otel_delivery_unconfirmed`. The lower bounds stay.
- **Contradictions.** Every Run is checked against the constraints that hold
  for every source. An exact value below a proven lower bound, which tree
  records and child records of different sources can produce together, is
  withdrawn with `coverage_bounds_conflict`.
- **Each metric by its own evidence.** Tokens and cost follow the same rules,
  each by its own records. A record that states no cost neither covers nor
  hides a cost, so a token summary never erases the cost of a child.

Each report field is decided on its own. It is complete when every amount of
that field is exact, whatever the other fields are, and its observed value adds
the lower bounds. Cost and API duration follow the same rule.

#### Cost and API Duration

A cost is a proven lower bound, with an exact value only when every cost is
exact. Usage whose cost is neither stated by a record nor priced from the
pricelist (section 3.5) leaves the estimate incomplete.

Upstream states API durations per record, without saying whether each is an
increment or a running total. A stream here is one source and anchor:

- **One stream.** Its durations are not assumed to add up. Over the whole work
  item, a stream proves the largest duration it states, wherever its records
  are, and is exact only when it states one duration in one record. Distinct
  streams add up.
- **Uncertain placement.** A duration without an anchor may belong to any
  stream, and a `run_tree` duration may include the durations below its Run.
  Both count only in ways that hold for every placement, and leave the value
  incomplete. For each Run whose `run_tree` duration has durations below it,
  either that duration or what lies below it counts.
- **Choice.** Every combination of these choices holds for every placement,
  with each stream counted once over the whole work item by its largest
  duration. The observed value is the largest that any combination proves, so a
  duration added anywhere never lowers it.
- **Limit.** For each Run tree the search keeps only the outcomes that no other
  outcome of that tree covers, and folds streams that no reading outside the
  tree shares into their sum. Beyond 256 outcomes per tree it keeps the largest
  and warns with `coverage_choice_truncated`. The value is then still a lower
  bound, but may lie below what some combination proves.
- **Missing records.** A Run that declares missing usage records leaves the API
  duration incomplete too.

Reports state both values: `estimated_cost_usd` with
`observed_estimated_cost_usd`, and `run_api_duration_ms` with
`observed_run_api_duration_ms`. A value is `null` without evidence. It is `0`
only when upstream states zero or, for a cost, when the pricelist prices the
usage at exactly zero.

#### Per-metric coverage

Select the Runs and active evidence once. Fold each measurement into its own
sample. Resolve request membership against the independent inventory and
compute token, API-duration and cost values with the existing coverage
forest. Joint increments of tied counters are proved again for each whole
comparison selection. A group cannot borrow an increment from another
group. A tree reading can cover a child with no reading of its own. Never
add a parent's tree amount to that child's direct amount. Counts of covered
records describe the evidence and cannot be added to recover a token total.
Withdraw exact token and cost totals once for the selected forest if a Run
lacks both usage and a covering ancestor. Preserve every proven lower bound.
Run API time also needs a reading for each selected Run. Incomplete cohort
selections can prove time bounds while their observed samples stay intact.

For each metric keep an exact value where proven, otherwise a proven lower
bound if available. Use unknown for an applicable metric with missing
evidence and not applicable when there is no such population. A measured
zero can be exact or a bound. A reason counts affected objects, so two
missing requests in one inventory count twice. Two observations of one
attempt contribute one current state. An unenumerated gap counts once per
Run. Compare each unambiguous inventory within its own Run before merging
counts. A sibling with no inventory or conflicting inventories cannot hide
those differences. Count each parent with a subtree overlap once. A single
object can affect multiple metrics. Display codes on a Run
are distinct, in first occurrence order.

Request latency uses the native value or a verified planner interval for the
same request. Count each request once. Sum known durations separately from
Run API time, declared wall time and reported waiting time. These sums
cannot establish cross-Run clock comparability. Tool timing uses only valid
intervals and is independent of result confirmation. See the
[report contract](../cli/coverage.md#effective-coverage).

#### Coverage Precision Checks

Compare each reported bound with the minimum over all legal histories.
Use distinct native request deltas as an independent check. A replay,
restart or reversed input order must preserve the coverage decision.
A floating-point sum can differ by one rounding step.

```sh
cargo test --locked --test coverage_precision -- --nocapture
cargo test --locked --lib coverage::precision -- --nocapture
```

The [source suite](../../tests/coverage_precision.rs) exercises adapter
evidence. The [API duration suite](../../src/coverage/precision.rs)
uses synthetic Run durations. Request latency alone cannot supply a
Run API duration. See the [original measurements](https://github.com/illusion-tech/agent-run-tracker/blob/f7610b34a617fa64bf7b5f6515202c27dec15fd5ff3f613a3f8d9f931e9c64ea/docs/architecture.md#coverage-precision-checks)
for evaluated histories and cases where the bound is conservative.
