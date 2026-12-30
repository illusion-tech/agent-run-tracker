# Architecture & Data Flow

Follow a record from a [source file](adapters.md) to a report or a
published dataset. See the [CLI guide](cli-design.md) for commands and
the [upgrade guide](compatibility.md) for changes to existing reports.

| Question | Where to look |
| --- | --- |
| What goes into Git? | [Storage](#2-core-storage-invariant-jsonl-is-the-sole-source-of-truth) · [Redaction](#4-redaction-gate-redactionrs) · [Publication](#7-publication-publishrs) |
| Which measurements count? | [Usage bounds](#32-usage-bounds--parentchild-scopes) · [Tools](#33-tool-time-accounting) · [Prices](#35-read-only-pricelist-cost-recomputation-pricingrs) · [Requests](#37-request-membership) |
| What makes a replay safe? | [Record identities](#62-source-anchor-and-record-identity) · [Transactions](#64-write-and-projection-transactions) · [Multiple sources](#69-multi-source-merge) |
| Where does a commit link point after a rebase? | [Rebase mapping](#5-deterministic-rebase-sha-backfill-git_syncrs) · [Run links](#run-links-across-branch-rebases) |

Code comments and error messages cite the sections below by number, so a number
stays with its subject.

## 1. Module Layout

The workspace holds two crates. `agent-run-registry` embeds the
[harness, runtime and model registries](registry.md) and the public
reference pricelist. It checks data integrity and exact ID matches.
`agent-run-tracker` provides the library in `src/` and the `art` binary.

Records, identity and rules:

| Module | Responsibility |
| --- | --- |
| `schema.rs` | Event contract types: `EventEnvelope`, `EventPayload`, `NormalizedUsage`, `Provenance` and others |
| `run_id.rs` | Generator and strict validator of `run_<26-char lowercase Crockford Base32 ULID>` |
| `identity.rs` | Typed record identities, their canonical encoding and the claims they make |
| `rules.rs` | The record and data-repository rules that the writer and `art validate` share |
| `redaction.rs` | Redaction scanner for public records |
| `work_item.rs` | Work item IDs and the dataset declaration of a data repository |
| `copilot.rs`, `copilot/watch.rs` | Copilot call identity, primary meter and merge of field evidence; private, rebuildable state of the watcher |

Adapters, under `src/adapters/`:

| Module | Responsibility |
| --- | --- |
| `codex.rs`, `codex/` | Codex format detection and CLI event mapping; Desktop event mapping and token accounting |
| `claude_code.rs` | Entry of the Claude Code import: recognizes a session transcript |
| `claude_transcript.rs`, `claude_transcript/` | Claude Code session transcript; its compaction calls and coverage proofs |
| `claude_otlp.rs` | Claude Code OTel log events (OTLP/JSON lines) |
| `claude_events.rs` | Events of a Claude Code cloud session (`list_events` pages) |
| `antigravity.rs` | Antigravity transcript JSONL |
| `mcode.rs` | MiniMax Code session log |
| `zcode.rs` | ZCode session store, read-only |
| `opencode.rs` | OpenCode session store |
| `copilot_otel.rs`, `copilot_session.rs` | Copilot OTel file export; Copilot session journal |
| `preview.rs` | Evidence kept for a preview while records are selected; never part of a record |

Data repository, writes and local state:

| Module | Responsibility |
| --- | --- |
| `layout.rs` | Data-repository layout, dataset keys and section directories |
| `write.rs` | The write transaction: locks, staging, claims, append |
| `write/drafts.rs`, `run_draft.rs` | Verified local release and recovery of unlinked Runs, draft visibility and write protection |
| `fs_atomic.rs` | Atomic file replacement and operating-system file locks |
| `catalog.rs` | Rebuildable local catalog of Run files, claims, anchors and counter streams |
| `validate.rs` | Validator of a whole data repository over the shared rule set |
| `baseline.rs`, `baseline/archives.rs` | Append-only check against a Git baseline commit; links to task archives in that commit |
| `pin.rs` | The ART release pinned in `art-version.json`, compared with this build |
| `publish.rs` | Publication of a work item or Run to the remote of a data repository |
| `config.rs` | User configuration (`~/.config/art/config.json`), producer IDs and the active pointer of a worktree |
| `pending_state.rs` | What the last import of each file and range left pending |
| `deferred.rs` | Records of Runs whose end waits until their session stops |
| `git_dir.rs` | Discovery of the Git directory and `HEAD`, asking Git outside the default rules |
| `commit_oid.rs` | The commit OID that `art run link-commit --oid` records |
| `git_sync.rs` | Mapping of PR commits to the commits that landed on `main` (SHA-1 and SHA-256) |

Projection and reports:

| Module | Responsibility |
| --- | --- |
| `store.rs` | SQLite projection: atomic batches, rebuild and queries |
| `store/measurements.rs`, `store/details.rs` | Projected usage records of a Run; per-Run evidence of a work item |
| `store/breakdown.rs`, `store/breakdown/` | Distribution groups of a work item and Run interval calculations |
| `store/compare.rs`, `store/compare/` | Cohort validation, assignment and coverage |
| `store/links.rs`, `store/links/` | Repair and retry evidence |
| `cache_file.rs`, `cache_layouts.rs` | Ownership of the local SQLite caches; layouts of earlier, unmarked caches |
| `usage.rs` | Usage bounds and the field constraints of each source |
| `counter.rs` | Attribution of cumulative counter growth to readings |
| `coverage.rs` | How the usage records of a work item add up |
| `dedup.rs` | Cumulative and active tool time |
| `model.rs` | Canonical model IDs of reports, from the model registry |
| `pricing.rs` | Cost recomputation from the reference pricelist |

Command line, compiled into the `art` binary only:

| Module | Responsibility |
| --- | --- |
| `main.rs` | Entry point, clap definitions, command handlers and exit codes |
| `describe.rs` | Offline description of the built clap tree, with result and effect metadata on command variants |
| `diagnostic.rs` | Versioned JSON diagnostics, retry guidance and preservation of command-specific receipts |
| `report.rs`, `report/` | Text rendering of reports |
| `task_fields.rs` | [JSON field selection and pagination](cli-design.md#select-task-fields) on a single task snapshot |
| `run_end.rs`, `run_restore.rs`, `run_defer.rs` | Ending a Run; restoring an ended Run; deferring and finalizing an end |
| `inspect.rs` | Read-only import preview |
| `locate.rs`, `locate/` | Session lookup in an authorized directory |
| `capabilities.rs`, `capabilities/workflows.rs` | Offline source discovery and workflow requirements by harness, source and evidence version |
| `registry.rs` | Commands over the embedded registries |
| `version.rs` | Build origin, from the facts that `build.rs` records |
| `help.rs`, `i18n.rs`, `i18n/` | Translated help and messages, embedded from `locales/en/` and `locales/zh-CN/` |

## 2. Core Storage Invariant: JSONL Is the Sole Source of Truth

```text
Harness logs / CLI lifecycle
        │
        ▼ (parse + normalize + redaction gate)
data/v1/repos/<repo>/
├── runs/YYYY-MM/<run_id>.jsonl        ◀── Append-only source of truth (Git-tracked)
├── prs/<thousand-bucket>/pr-<n>.json  ◀── PR commit mapping records (Git-tracked)
├── tasks/<thousand-bucket>/task-<n>.json
└── tasks/<thousand-bucket>/links-<n>.json  ◀── Optional verified scopes
        │
        ▼ (idempotent ingestion / `art sync rebuild`)
Local SQLite cache (telemetry.db)      ◀── Derived index only (.gitignore'd, disposable)
```

A **data repository** is a Git repository with this layout. A **dataset** is
one repository key under `data/v1/repos`. It holds the records of one business
repository, the repository that the Runs worked on.

- **Plain files in Git.** All persistent data are append-only JSONL and small
  JSON files. There is no cloud database.
- **Disposable cache.** The SQLite cache (`TelemetryDb`) can be deleted at any
  time. `art sync rebuild` recreates it with identical aggregates.
- **Idempotent records.** Every record carries a globally unique
  `ingest_event_id`. The writer skips an identical replay and refuses a
  different record under the same ID with exit code `2`.

An import writes in three stages:

1. Open the write transaction (section 6.4) and stage the parsed records in
   memory. Staging applies the record rules, redaction included, and checks for
   conflicting records and claims.
2. Persist the producer ID of the source file in `producers.json`.
3. Append the staged records to the Run file.

A producer ID is an opaque `prod_<ulid>`, assigned once per Run, adapter and
source file. `producers.json` lies beside the user configuration and never
enters the data repository. An explicit `--producer-id` is used as given and is
not stored there.

This order makes a failure safe to retry. If the configuration directory is not
writable, the import stops before it writes any JSONL. If the append fails, the
reserved producer ID remains for the retry.

## 3. Deduplication & Aggregation Rules

### 3.1 Cumulative Counter Streams (`counter.rs` + `store.rs`)

A record with `metric_mode = cumulative_snapshot` is a reading of an upstream
counter. It carries a `CounterStreamKey`, a 7-tuple that names the counter
([section 6.3](#63-counter-identity-and-attribution)).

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
([`claude_code_session_events`](sources/claude_code_session_events.md#usage)).

How the input fields constrain each other depends on the source, which declares
it once (`usage::Semantics::of`):

| Semantics | Sources | Constraint |
| --- | --- | --- |
| Partition | Claude Code (transcript, OTel logs and session events), MiniMax Code | Input is exactly uncached input plus cache reads plus cache writes, whether or not a record discloses all three. Three exact categories force the total. The total and two exact categories force the third. The known categories add up to a lower bound of the total. |
| Subsets | Every other source, such as Codex, Antigravity and [`zcode_session_store`](sources/zcode_session_store.md) | The categories are parts of input that may overlap, so only the largest one bounds the total. |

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
   ([First Growth of a Resumed Counter](#first-growth-of-a-resumed-counter)).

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
[report contract](cli-design.md#effective-coverage).

#### Coverage Precision Checks

[Source tests](../tests/coverage_precision.rs) and [API duration
tests](../src/coverage/precision.rs) measure how close the coverage rules come
to what the evidence allows
([#21](https://github.com/illusion-tech/agent-run-tracker/issues/21)):

```sh
cargo test --locked --test coverage_precision -- --nocapture
cargo test --locked --lib coverage::precision -- --nocapture
```

The source tests feed generated logs and one captured OTLP session through the
adapters. They enumerate the legal counter histories and add up distinct
request deltas directly from the inputs. The minimum over all legal
interpretations is the strongest lower bound that can be guaranteed, and a
single possible value is exact. In none of these cases does a report overstate
a bound, claim a false exact value or replace missing evidence with zero. The
tests limit the known losses and allow tighter results.

**Codex CLI.** Two Runs read one thread. The first reads (2 input, 1 output),
the second (2 or 3, 1 or 3). With a zero or missing baseline and with ordered,
tied or absent times, this gives 24 evidence sets. Each is queried for either
Run alone and for both together, 72 reports in all. For each field on its own
(section 6.3), the reference tries both orders that fit the field and its
times, and every integer baseline that the first reading allows. The table
and examples below describe counter attribution in a fully covered synthetic
control. The same readings from real CLI event formats have identical observed
lower bounds in all 72 reports. Their complete Run totals remain unknown
because stdout cannot prove compaction coverage (section 3.6).

| Field | Undetermined | Exact and reported | Exact but omitted | Lower bound shortfall |
| --- | ---: | ---: | ---: | --- |
| Input | 36 | 36 | 0 | 0 |
| Output | 36 | 36 | 0 | 0 |
| Derived total | 42 | 30 | 0 | No separate observed field |

- With a zero baseline, two readings of (2, 1) at the same time leave the share
  of either Run uncertain, with lower bounds of (0, 0). A work item with both
  Runs proves (2, 1) and a total of 3. A missing baseline can still leave the
  joint sum unknown. Equal readings on distinct threads add up independently.
- A share with exactly zero output has exactly zero reasoning tokens. Reasoning
  stays unknown for a Run without a reading, for a resumed reading with only a
  zero lower bound, and for positive output without a reasoning count. Cache
  subsets follow the same zero rule for exact input.
- Within one Run, a resumed reading states output 1, and a reading with
  baseline evidence states output 3. Both state reasoning 1. The first growth
  includes that reasoning token and cannot exceed 1, so the report gives
  exactly 3 output tokens and, with 6 input tokens, 9 in total. If the first
  output is 2, the output may be 2 or 3 overall: the lower bound is 2, and the
  exact output and total stay unknown. Missing or tied times and exchanged
  execution IDs change none of these results. The control stream has
  explicit baseline evidence. Ordinary Codex CLI readings of 1 and 3
  without that proof establish only 2 output tokens of growth, with
  or without six intervening unmetered items. Both v1 bindings stay valid.

**Claude Code.** Each generated request is a `RequestCompleted` delta. The
[transcript](sources/claude_code_transcript.md) identifies a message by
`message.id`, and [OTLP](sources/claude_code_otlp.md) an API request by
`request_id`. The `run_tree` scope of a subagent states where the call ran; its
usage belongs to that single call. Distinct requests add up even when they use
the same token category or report identical amounts.

The tests match native IDs, scopes and amounts with the generated input before
they add up that input once per identity. For both sources the writer skips a
replay in the same Run and refuses the same identity in another Run with
`record_owned_by_other_run`. Missing calls can add usage, so
`transcript_unrecorded_calls` and `otel_delivery_unconfirmed` leave exact
totals and the full request count unknown. A transcript Run loses the first gap
once its coverage proofs pass every check (section 3.6).

All ten generated parent/child cases equal the independently computed lower
bounds, without an overlap warning:

| Sample | Cases | Observed input | Observed output | Observed cost in USD |
| --- | ---: | --- | --- | --- |
| Transcript with a separate root | 3 | 7, 8, 9 | 10 each | Absent |
| Transcript with matching or different input categories | 2 | 2 each | 2 each | Absent |
| OTLP with zero or one stated price | 3 | 3 each | 3 each | Absent, 0 or 0.25 |
| OTLP with both prices stated | 2 | 3 each | 3 each | 1.00 each |

In the OTLP cases the subagent's (2, 1) and the child's (1, 2) both count, in
either price order. The captured OTLP session agrees with the engine's own
`cost-state`, which only the test reads: 194,152 input tokens, 2,523 output
tokens and USD 0.01111644. With an independent child of (1, 2) and USD 0.25 it
gives 194,153 input tokens, 2,525 output tokens and USD 0.26111644 across eight
requests. Both checks allow less than one nanodollar of price difference.

**Import order.** A clean JSONL rebuild, one batch, single records with a
restart, reopening and replay agree on the entire `TaskSummary`, warnings
included. The same holds for the reversed input. The two orders differ only in
the observed cost of the captured OTLP session, by one floating-point step
(about USD 1.73 × 10⁻¹⁸), which adding the five direct prices and the two
subagent prices separately reproduces. Only the comparison across orders allows
that step.

**API duration, report layer only.** No adapter supplies a Run API duration;
OTLP `duration_ms` measures request latency. The losses below are therefore
synthetic and measure no current source. The test enumerates every
parent-or-child selection and counts distinct pairs of stream and milliseconds.
All 256 small inputs of two pairs match. To reach the limit of 256 outcomes,
each parent has its own stream at 2 ms, each leaf a separate stream at 1 ms,
and the root repeats the stream of each parent:

| Pairs | Root reading per stream | Choices | Full bound | Report | Truncation warning |
| ---: | ---: | ---: | ---: | ---: | --- |
| 8 | 2 ms | 256 | 24 ms | 24 ms | No |
| 9 | 1 ms | 512 | 18 ms | 18 ms | Yes |
| 9 | 2 ms | 512 | 27 ms | 22 ms | Yes |

All three exact durations stay unknown. Truncation costs 5 ms, in the last row
only. A second loss needs no truncation. Take two distinct streams at 1 ms each
and one reading without an anchor, which may belong to either stream or to a
third. A reading of 1 ms leaves the bound at 2 ms. A reading of 2 ms raises it
to 3 ms, because it can join only one stream. ART reports 2 ms in both cases.

#### Task JSON selection

`TelemetryDb::task_member_summary` computes the primary task and member
union in one read transaction. The CLI selects fields from that result
and slices rows only after computing all totals and warnings. The page
offset indexes the original array. An offset carries no snapshot between
invocations.

To reproduce the output size check, run
`cargo test --locked --test cli_workflow reports::fields::summary_bytes -- --nocapture`.
The test validates both datasets and compares the
[five selected fields](cli-design.md#select-task-fields) with full JSON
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

#### Run Detail Queries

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

#### Work Item Distributions

`TelemetryDb::task_breakdown` reads the linked Runs, the synchronized PRs and
the measurements in one SQLite read transaction. It shares `task_coverage` with
the work item report. That function passes each projected record to its caller
before the record enters the coverage forest, so all dimensions use the same
snapshot. The [CLI contract](cli-design.md#work-item-breakdown) describes the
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

#### Repair and Retry Links

[Repair and retry evidence](cli-design.md#repair-and-retry-evidence) lives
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

#### Cohort Comparison

The [cohort query](cli-design.md#comparing-work-items) binds one validated
manifest to a dataset declaration. It checks times during the normal projection
and holds the transaction through selection and measurement. The manifest stays
in memory. The query retains the original Run links and the ancestor graph.
It separately evaluates [work analysis](#work-analysis) for each group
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

### 3.3 Tool Time Accounting

For direct Codex Desktop imports, `tool_call_completed` is the historical
event envelope for one tool observation. Its status can be pending.
Fold the [observations](sources/identity.md#notes-by-source) by
`tool_call_id` before counting calls, attempts or intervals. An update
keeps its original member, role and work item. The strongest admissible
state wins in either insertion order. Only a verified terminal can supply
an end for a new direct tool. Rebuilding retains any timing already
recorded by older adapters.

`TelemetryDb::ingest_events` checks the whole batch against prior committed
calls before deduplicating event IDs. The initiating record must be in
the same batch or already projected. Each update must improve on that
original. When stages arrive out of order, an intermediate observation
can fill in the history without replacing a stronger result. The same
stage cannot change the terminal status or end time. The projection
retains the call digest, a digest of the immutable initiation fields,
the original and lowest update stages and the terminal outcome, if any.
For a tool without a native ID it retains a digest of the original
record, including the owning Run and excluding the importing producer.
An identical API retry is harmless. A second physical line is invalid.

T3 calls and attempts retain one Run across batches. A native attempt
can have several positions in the same thread and log. After a rollback,
requests and tools use the verified log and ordinal. Two verified logs
can reuse an ordinal. The claim catalog indexes direct tools and verified
suffix positions separately. Each writer checks the opposite index by
thread and ordinal because a direct tool has no verified log identity.
For identified tools the catalog also compares the thread-scoped
call digest across the two import paths. A copied call can move to a
different ordinal. For a T3 import, the catalog joins the attempt's
scope with the locator's digest regardless of record order. This pair
identifies one native attempt across all Runs. Separate provider
instances can use the same digest. The projection checks the same
claims in the transaction that writes the observations.

An identified direct replay with unchanged admissions, credits and
usage can reconcile a result against a separate T3 rollback request.
The binding supplies the ordinal only after the source session, history
boundary, response ID and original record agree. A fork, missing baseline
or subsequent rollback anywhere in the snapshot invalidates this binding.
An unkeyed tool in the same selection must match its original record.
The reader verifies the published token counts at the bound ordinal.

Reports state two durations of tool calls. Both use the top-level calls, those
without a `parent_tool_call_id`, that state both times, as half-open intervals
`[started_at_ms, ended_at_ms)`. An empty or inverted interval counts zero.

- **`tool_cumulative_time_ms`** is the sum of the interval lengths.
- **`tool_active_time_ms`** is the length of the union of the intervals within
  a Run, so parallel tool calls do not inflate it. A work item adds up the
  values of its Runs.

### 3.4 Model IDs (`model.rs`)

A request record keeps the model name as upstream wrote it, in `raw_model_id`,
and nothing derived from it. Records are compared on what they hold (section
6.2), so a derived name would make a new import conflict with an earlier one
whenever the rules or the registry change. Reports derive the model each time
they are built. The projection cache stores the upstream name, so a change of
the rules needs no rebuild.

The provider is a property of the model, not of the harness: Claude Code, Codex
and Antigravity can all reach models of other providers. A report names each
request by `model::canonical(source, raw_model_id)`, which compares names in
ASCII lowercase and takes the first that applies:

1. the ID that the model registry holds under that name;
2. the target of a registered alias, such as `claude-opus-5.5`;
3. the one registered ID whose model part is the name, such as
   `anthropic/claude-opus-5-5` for `claude-opus-5-5`;
4. a name that already names its provider, as written, unregistered;
5. when no registered ID has the name as its model part and only one registered
   provider uses the leading family token of the name (`claude`, `gpt`,
   `kimi`), that provider and the name as written, unregistered;
6. the name as written, unregistered.

A registered model takes the spelling of the registry. An unregistered one
keeps the spelling of upstream, so `Qwen/Qwen2.5-Coder-7B-Instruct` stays as it
is, and two spellings of one unregistered name are two keys. A name may hold
any UTF-8 text. A record that states no model is `unknown`.

Only Antigravity appends an effort level to a model name
(`gemini-4-neon-medium`). Its name is looked up whole first, because a
registered model may itself end in such a word (`vispark/vision-medium`). Only
an unregistered name whose last `-` part is a known effort level is read as
that model and that effort. The adapter records the name only. The report takes
the effort from the name, ahead of the configured effort that the record
states.

Report keys are `model[effort]`. `unregistered_models` lists the models that
the registry does not hold, such as a harness's own name for an internal call
(`codex-auto-review`). Whether such a model is acceptable is the consumer's
decision.

The registry holds canonical IDs taken from models.dev (MIT), local
registrations and aliases, each with its source. The [model registry guide](registry.md#3-model-registry)
explains registration and snapshot updates. Resolving an ID with a newer
registry can change the report while the recorded value stays intact.

### 3.5 Read-Only Pricelist Cost Recomputation (`pricing.rs`)

Reports estimate the cost of requests that state none from the public
[reference pricelist](registry.md#4-public-reference-pricelist-pricelistjson).
The computation runs when a report is queried and changes no stored data:

- Published Run files are never rewritten.
- The projection (`CACHE_SCHEMA_VERSION = 52`) stores only the facts of the
  records, such as `cost_basis`, `started_at_ms`, `ended_at_ms` and
  `recorded_at_ms`.
- Version 1 link bindings (`TelemetryDb::binding_measurements`) never read the
  pricelist, and no recomputed cost enters their `breakdown::Amount` hashes.

#### Which Records Are Priced

- A record with a native `cost_usd` keeps that value and its `cost_basis`, such
  as `sdk_estimated` or `billed_actual`.
- A `RecordKind::Request` record without a native cost is priced from the
  pricelist. `Snapshot`, `Summary` and `Turn` records without one stay unpriced.
- A T3-bound request needs one unambiguous provider-reported model to
  use that pricelist. A missing or conflicting report contributes no
  estimate, even to the observed amount. Other eligible requests keep
  their amounts. Cost-bearing model groups follow the same attribution.
  Native cost and its original basis still take precedence.

Two kinds of historical v3 records read as `cost_basis = "unknown"`:

- A record with `cost_usd` and `cost_basis: null` stays readable and is never
  upgraded to `sdk_estimated`. The writer and `art validate` still require the
  two fields together.
- A record stamped `cost_basis = "pricelist_recomputed"` states no
  `pricelist_version`. It has the pricing gap
  `historical_pricelist_version_unknown`, so an unverified historical amount
  never blends into the amounts of the bundled pricelist.

#### Price Lookup

The model is resolved by `model::canonical`. The date is the UTC date of
`started_at_ms`, else of `ended_at_ms`, else of `recorded_at_ms`. The price is
the entry of `agent_run_registry::pricelist()` in effect on that date. A
request stays unpriced when its model is unregistered or not in the pricelist,
when it states no time, or when no entry is effective on or before that date.
`art report doctor` surfaces the reasons, with `registry_version` and
`pricelist_version`: `unpriced_models`, `unpriced_missing_timestamp_requests`,
`unpriced_before_pricelist_requests`, `unpriced_missing_rate_requests` with
`unpriced_missing_rates`, and `unpriced_incomplete_usage_requests`.

#### Pricing of Bounds

Rates apply to `usage::Bounds` under the semantics of the source (section 3.2):

- **Zero and `null`.** Zero tokens cost `0.0` even at a `null` rate, and
  unknown tokens cost `0.0` at a rate of `0.0`. Nonzero or unknown usage at a
  `null` rate leaves `estimated_cost_usd` unknown, and only proven lower bounds
  enter `observed_estimated_cost_usd`. A `null` rate is never treated as `0.0`.
- **Partition.** Uncached input, cache reads, cache writes and output are
  priced directly.
- **Subsets.** When a record omits `uncached_input_tokens`,
  `estimated_cost_usd` stays unknown unless input is `0` or the three input
  rates are equal. `observed_estimated_cost_usd` is a conservative lower bound
  over input, its known categories and output that counts no token twice.

Each request ends in one of three states:

| State | Values |
| --- | --- |
| Exact | An exact cost, including exactly `$0.0` when every active category costs `$0.0` |
| Lower bound | A positive proven lower bound and no exact cost |
| Unpriced | No cost; a request that discloses only unpriced categories never gets a `pricelist_recomputed` lower bound of zero dollars |

Every unresolved reason (`PricingGap`) is kept beside a partial lower bound and
reported in `pricing_gaps`.

#### Cost Basis

Amounts with different `cost_basis` values are never silently added together.
An aggregate of several bases reports `cost_basis = "mixed"`, states
`estimated_cost_usd` and `observed_estimated_cost_usd` as `null` in JSON, and
gives the separate totals only in `cost_by_basis`. Runs of a subscription
harness that are priced from the public pricelist always carry
`cost_basis = "pricelist_recomputed"`, never `"billed_actual"`.

### 3.6 What a Run's Usage Counts

A Run's usage is the usage of its Agent work calls. A model call is Agent work
when its output enters the agent's working context:

- the main loop;
- a subagent, whose result returns to its parent;
- a compaction, whose summary replaces the context. It counts whether or not
  the harness applies the summary, so a precomputed summary that the harness
  computed again counts too.

Calls that serve only the harness's interface or its flow control are no part
of a Run, whichever source records them. Titles, prompt suggestions and the
classifiers of an automatic permission mode are examples; the list is open. A
side chat (`/btw`) is no part of the Run either. A fork that continues the work
item counts under the range rules of its source ([Range
import](sources/ranges.md)), like any other session.

Reports state the cost of these calls as the estimated cost of the Agent's
work, never as the bill of the account that ran them.

A Run is `complete` when its records prove that they hold every Agent work call
of the Run. Its totals and request count are then exact. The definition is the
same for every source. What the records prove depends on the source:

- **Codex.** A Desktop thread writes a `token_usage_record` for each of its
  responses, the response of a compaction included, and the record's
  `thread_token_usage` counts it. ART reads these records beside the cumulative
  readings of the thread. A [matched compaction between flat readings](sources/codex_desktop_jsonl.md#context-compaction)
  counts once and cannot absorb later ordinary growth. A marker with a
  nonblank response ID missing from the entire file leaves the admitting
  Run with `missing_compaction_response`, even without a usage summary.
  Each direct Desktop revision replaces the full set of missing response
  anchors for that source and Run. In the latest revision of each source,
  zero means no missing response and NULL means a historical gap with
  unknown cardinality. Add the known counts and one per Run with any
  such historical gap. Hosted snapshots count distinct unresolved
  responses within their owner. In
  [CLI 0.179.0](sources/codex_cli_jsonl.md#context-compaction), `turn.completed`
  counts local summarization but can omit remote compaction without a visible
  marker. A CLI reading without an exhausted matching native interval
  leaves `codex_compaction_unverified`.
  A precise counter share still gives only a lower bound on Agent work.
- **Claude Code session transcript.** In measurements on `sdk-cli` 2.1.352 and
  on `claude-desktop` and the interactive CLI (`cli`) 2.1.353, the transcript
  files held every main-loop, subagent and compaction request that OTel
  reported, and only auxiliary calls were outside them. The matched requests
  had the same usage, except two precomputed compactions whose usage was not
  compared.

  Each import writes a coverage proof of its selection and of what it
  published. A Run has no source gap when its proofs, on a verified entry
  point, show that:

  - every selection is proven whole, and a proof lists every transcript request
    of the Run;
  - no attempt is unanswered and no launch is still running;
  - every launch of a subagent ended at a reply imported from its whole file;
  - every compaction call that the proofs saw is imported, and every boundary
    is matched with an answered call: one that a Run holds, or one that the
    compaction log shows outside every Run's range, which is no part of the Run's
    usage.

  The [report rule](sources/claude_code_transcript.md#report-rule) defines
  these checks. Any other Run keeps `transcript_unrecorded_calls`, as does
  every Run imported before proofs existed.
- **Claude Code OTel logs.** Every `api_request` is imported, auxiliary calls
  included, because `query_source` is not mapped, and nothing proves that every
  event arrived (`otel_delivery_unconfirmed`). No Run of this source is
  complete, and its observed totals may include calls outside its usage
  ([`claude_code_otlp`](sources/claude_code_otlp.md)).
- **Claude Code session events.** The growth of the running totals of a session
  covers the main loop, compactions and, as its documentation states, subagents.
  Usage of a model that no request of the turn names is auxiliary and is left
  out. In a turn with a compaction or a subagent, an auxiliary call to the same
  model cannot be told apart, so only the usage that the turn states of its main
  loop counts, as a lower bound (`unseparated_turn_usage`). Nothing proves that
  the file holds every event, and no subagent was measured, so these Runs keep
  `transcript_unrecorded_calls`
  ([`claude_code_session_events`](sources/claude_code_session_events.md)).
- **MiniMax Code, ZCode and OpenCode.** Their logs and stores do not prove that
  they hold every request, each for reasons of its own, so their Runs keep
  `transcript_unrecorded_calls`
  ([`minimax_code_session_jsonl`](sources/minimax_code_session_jsonl.md),
  [`zcode_session_store`](sources/zcode_session_store.md),
  [`opencode_session_store`](sources/opencode_session_store.md)).

### 3.7 Request membership

The `request_coverage` projection keeps request identity independent of
usage coverage. Each population at one cutoff has a set of observed native
members and zero or more independently verified complete membership
claims. Normalize revisions to their original keys. Include distinct
attempts with unknown or zero usage. A turn, cumulative reading, summary,
tool or declaration contributes no request. Unresolved identity withholds
the exact count.

Compare every active claim before comparing its members. Equal sets replay
idempotently. Different sets yield `conflicting_manifests` even if one
exactly matches all observations. Missing and extra keys are separate gaps.
With no evidence, zero observations leave the exact count null. Only
independent evidence of an empty population establishes zero. A token
aggregate cannot settle membership and a membership conflict cannot
invalidate an independent aggregate.

Native log readers supply observations only. The [separate inventory
reader](cli-design.md#independent-request-evidence) accepts an operator-verified
upstream list for one closed T3 Run, including child threads and compactions
and excluding auxiliary calls. The declared upstream contract and exhaustion
are trust inputs. The reader checks the Run interval, root consistency,
unique entries and count. It resolves each expected reference only through
bindings in the same Run. Unseen references stay pending. A selection or
its launch evidence cannot prove its own completeness.

For a union, each Run needs an unambiguous inventory. Compare sets after
resolving bindings and deduplicating native keys. Work-item views with a
shared Run, incomplete cohorts and direct-only slices have no proof of
their finer population. The repository still counts a shared Run once.
Recompute for a new cutoff. A comparison against a frozen earlier snapshot
requires the corresponding earlier files.

## 4. Redaction Gate (`redaction.rs`)

`check_public_redaction` scans every Run record before it is appended.
`art validate <DATA_REPO>` scans the raw Run, PR and task records of the
selected root, and parses link records with unknown fields refused.
`art sync pr` and `art sync task` write their JSON without this scan: give them
only metadata that is safe to share, omit free-text notes, and review the
resulting diff locally.

The scan refuses:

1. **Private bills**: `cost_basis == billed_actual`.
2. **Forbidden keys**, in any case: `prompt`, `messages`, `content`, `stdout`,
   `stderr`, `command_line`, `shell_args`, `args`, `email`, `api_key`,
   `token_secret`, `authorization`, `cookie`.
3. **Local absolute paths** at the start of a string value: Windows drive
   paths, UNC paths, `/Users/`, `/home/`, `/root/`, `/var/`, `/tmp/` and
   `file://`.
4. **Secret patterns** anywhere in a string value: `sk-`, `ghp_`, `gho_`,
   `github_pat_`, `AKIA` and `-----BEGIN `. The scan recognizes no other
   credential format, so a bearer token without one of these patterns passes.
5. **Unknown fields**: every record type has a whitelist of public fields,
   nested objects included, and `raw_usage` holds only numbers and `null`.

Records of retired sources (section 6.7) are read against the whitelist they
were written under. It is the current one without `observed_usage` on request
records and with `model_id`, which must be a string there.

## 5. Deterministic Rebase SHA Backfill (`git_sync.rs`)

A PR merged by rebase gets new commit OIDs on `main`. `art sync pr` maps each
`original_oid` to its `main_oid`, for SHA-1 (40 hex digits) and SHA-256 (64 hex
digits) repositories alike. The evidence is the content of the commits: their
`git patch-id --stable` or, where that differs, a replay of the commit.

1. Read the commits of `--pr-range` (the final queued PR head) and of
   `--main-range` (the commits that landed on `main`), oldest first and without
   merge commits. The two lists must have the same length.
2. Compare the commits at each position by `git patch-id --stable`. A patch-id
   must be unique in its list, and a match at another position is refused.
3. Where the patch-ids differ, replay the original commit onto the landed
   parent and compare the trees.
4. Verify the `Agent-Run:` trailer and the commit message of the pair.
5. Record the mapping with its `main_oid`, or with `main_oid = null` and an
   `unresolved_reason`. The cache backfills it on both `primary_author` and
   `contributing` commit links.

### Replay

A rebase drops a hunk that the new base already contains, so the landed patch
is shorter and its patch-id differs. ART then runs
`git merge-tree --write-tree --merge-base=<original_oid^> <main_oid^> <original_oid>`
and compares the result with the tree of `main_oid`. Equal trees mean the same
change. The merge base must be the parent of that commit: the merge base that
Git finds is the fork point of the whole PR, which yields a different tree for
later commits of the same PR. The command writes only the resulting tree into
the object database and leaves refs, index and working tree untouched.

Replay needs `git merge-tree --write-tree` (Git 2.38) and `--merge-base` (Git
2.40). Without them ART judges by the patch-id alone and says so in its output
and in `unresolved_reason`. A replay that fails at run time, because of a
broken or unwritable object store or a parent or tree that does not resolve,
leaves the commit unresolved too. Both cases count in `replay.unavailable`;
`replay.supported` tells a missing capability from a failure at run time, and
the text output states which one occurred.

### Unresolved Commits

A squash, an ambiguity or a change that is not proven leaves `main_oid = null`.
ART never resolves a commit silently or by position and message alone.
`art report doctor` shows the `unresolved_reason`:

| Reason | Meaning |
| --- | --- |
| `commit_count_mismatch` | The ranges differ in length, possibly a squash; every commit of the PR stays unresolved |
| `missing_patch_id` | A commit has an empty diff or no patch-id |
| `ambiguous_patch_id` | Several commits of one range share the patch-id |
| `commit_order_mismatch` | The patch-id is at another position on `main` |
| `replay_tree_mismatch` | The replay yields a different tree |
| `replay_conflict` | The replay conflicts |
| `patch_id_mismatch` | The patches differ and no replay decided, with `replay unavailable: <reason>` |
| `agent_run_trailer_mismatch` | The `Agent-Run:` trailers differ |
| `commit_message_mismatch` | The commit messages differ |

`<reason>` is a stable classification, with the exit code where it matters,
such as `git merge-tree failed with exit code 128`. Git's own error text may
name local absolute paths, so it goes to local stderr only and never into a
record.

### Run links across branch rebases

The final PR range can start after a Run has already linked its commit.
The optional `commit_rewrites` array in a PR record keeps these earlier
names separate from `commit_mappings`. Each entry records a Run ID, an
ordered chain of full OIDs, the sources of any verified keep-base steps
and a nullable failure code. The last OID must identify a unique final PR
commit with a resolved mapping. The Run must have linked the first OID.
No short OID is expanded by looking at a rewrite.

For each step the caller identifies both commits explicitly. ART checks the
author identity and timestamp, full message, Run trailer if present, single
parents and nonempty changes. It replays the earlier commit on the later
parent and compares the resulting tree even when the patch IDs match.
By default a conflict fails. With an explicit keep-base decision, Git must
identify the conflicted paths. None may differ from the later parent, no
other path may differ from the replay tree, and a nonempty change must
remain. Only the OID of that step enters `kept_base`. Paths and Git stderr
stay local. Rewrite verification uses local objects only. Reading commit
ranges, computing patch IDs and replaying an ordinary landing follow Git's
lazy-fetch policy for partial clones. The same policy applies to baseline
validation, explicit OID resolution by `run link-commit` and the release
pin checks in `run start` and `report doctor`.
The [command description](cli-design.md#offline-command-description)
accounts for both remote reads and writes to the local object store.

At a shallow boundary, Git can hide a commit's parents from history
queries. When Git reports no parents, ART reads the raw commit headers.
A single parent already in the local object store can be used for replay
even across that boundary. A missing parent leaves a new chain unverified.
Roots and merges remain ineligible.

After indexing all PRs and resolving historical abbreviations, the cache
checks Run ownership and competing claims across the repository. The
trailer identifies the primary author. A contributing Run can link the
same commit when the trailer is unchanged across the chain. Only eligible
chains compete for names within a Run. A verified
chain gives its original link the PR number and main OID. The cache folds
other links on that chain into the original within that Run alone. Published
Run files retain every link. Rebuilding uses the persisted PR evidence and
requires no Git checkout.

After applying all successful chains, the cache attaches candidate
diagnostics only to remaining unresolved links with the same Run ID and
an exact full OID before the final name. The final commit keeps its own
landing result. A candidate never sets the link's PR or main OID, removes a
link or displaces an existing reason. Each candidate identifies the PR,
the first and final names and the stored verdict for the whole chain.
Verification stops at the first failure and stores no step number. The
cache also reports a separate obstacle to applying the chain when one
exists. See the [doctor example](cli-design.md#diagnose-a-rewrite-chain).

On resync, the stored Git verdict determines which paths must survive.
A null `unresolved_reason` protects a path even if the current checkout
cannot resolve that link. A new chain may cover several older paths only
when it verifies and retains every old name in order for the same Run and
landing. A missing Run can never authorize a new link. An explicit
`--drop-rewrite` selects a mistaken path by Run and complete OID sequence
within the PR being replaced.

| Diagnostic | Action |
| --- | --- |
| `unmapped_commit` | A PR exists for a task on this Run and no chain explains this link. Check the final ranges and whether the commit survived the rebase. |
| `rewrite_object_missing` | Restore the missing commit or its parent. A depth-one fetch of an earlier tip may omit its parent. |
| `rewrite_invalid_commit` | Check for a merge, root, empty change or unchanged parent. |
| `rewrite_metadata_mismatch` | Check the author, timestamp and complete commit message. |
| `rewrite_owner_conflict` | Check the Run, linked PR, task and commit trailers. |
| `rewrite_ambiguous` | Inspect repeated patches, overlapping chains and competing PRs. |
| `rewrite_merge_chains` | List all versions in order in one chain per Run and final commit. |
| `rewrite_evidence_conflict` | Check the accompanying cause. The PR file was left unchanged. For a confirmed wrong PR, resync it with the correct ranges and `--drop-rewrite RUN:OLD:...:FINAL`. |
| `rewrite_chain_changed` | Include every previously verified version in order. |
| `rewrite_landing_changed` | Compare the reported old and new main OIDs and check the main range. |
| `rewrite_target_outside_pr` | Check the PR number and final PR range. |
| `rewrite_drop_not_found` | Copy the exact Run and full ordered OIDs of a verified chain from this PR. |
| `rewrite_drop_conflict` | Do not supply the same chain for removal and verification. |
| `rewrite_replay_unavailable` | Check that Git supports replay and can write objects. |
| `rewrite_conflict` | Inspect the actual conflict resolution before considering `--keep-base`. |
| `rewrite_tree_mismatch` | Inspect changes introduced during replay. Leave unproved edits unresolved. |
| `rewrite_target_unresolved` | Resolve the final PR mapping first. |
| `rewrite_link_missing` | Check the original full OID and Run before syncing. |

### Commit Links

A commit link matches a mapping by its full `original_oid`, which
`art run link-commit` records after it resolves `--oid` in the repository of
the Run. The cache compares full OIDs in lowercase, because Git reads
hexadecimal digits of either case alike. A full link recorded in upper case
therefore matches its commit, and records keep the case they were written in. A
mapping whose `original_oid` is not a full OID matches no link, not even one
that holds the same string.

Older records may hold links with an abbreviated OID. They are never rewritten,
and their writer checked nothing, so a prefix alone proves nothing. When the
cache loads the dataset, after all of its PR records, an abbreviated link
resolves only when all of these hold:

- The abbreviation has at least 7 hexadecimal digits, Git's shortest default.
- Exactly one mapping across all PR records starts with it, case aside, and
  that mapping has a full `original_oid`.
- PR evidence ties that commit to the link: the `primary_run_id` of the
  mapping, read from the commit's `Agent-Run:` trailer, names the Run of the
  link, or the link names the PR of the mapping.
- If the link names a PR, the mapping belongs to that PR.

The link then takes the full `original_oid`, `main_oid`, PR and
`unresolved_reason` of the mapping in the cache, so a full link of the same
commit in the same Run absorbs it and the commit counts once. Different
original commits are never joined, even when they landed as one. Any other
abbreviated link stays unresolved. Unless it already holds a reason, its reason
is
`abbreviated_oid: no single PR commit attributed to this Run or to the linked PR starts with it`.
Forty digits are taken for a full SHA-1 OID unless a longer OID starts with
them.

## 6. Identity and Write Model (Schema v3)

This section defines how a record is identified, who owns it and how it reaches
a Run file, the projection and a report
([#16](https://github.com/illusion-tech/agent-run-tracker/issues/16)).

### 6.1 Principles

- Event identity derives only from upstream facts. The import path, machine,
  ART producer and import order never change an identity.
- `producer_instance_id` is provenance metadata. No identity, conflict or
  counter-stream comparison reads it.
- Run JSONL is append-only. The writer skips an identical record, rejects a
  different record under the same identity and never rewrites a record.
- A data repository receives Git commits, so the append-only rule is checked
  there by `art validate --base <REV>` (`baseline.rs`) against a baseline
  commit. A Run file that the commit holds must begin with the records it held,
  and a Run file or a PR or task record that it holds must stay at its path.
- Work item links preserve the normalized sets of claims, decisions and
  revocations at their original path. The writer checks the consistency of the
  graph across batches and serializes changes with PR replacements.
- Baselines, coverage and deduplication are decided when reading. The result is
  independent of line order, batch boundaries and database reopening.
- Each invariant has one definition. The writer, `art validate` and the
  projection call the same identity codec and the same rule set; no entry point
  has its own copy of a check.
- Harness-specific rules live in adapters and in the per-source identity
  grammar. The write layer never branches on a `source` name. The rule and
  projection layers do so only for facts of particular sources: Desktop usage,
  the source gaps of section 3.6, transcript coverage proofs, Copilot field
  evidence and hosted request bindings.

#### Root runtime declarations

An optional `execution_evidence` event is staged in the same transaction
as `run_started`. Its typed `fact` has `kind = root_runtime_declared`,
a registered `runtime_id` and an optional numeric `runtime_version`.
Its timestamp equals the Run start. The key
`art_cli:<run>:execution:ctx_<digest>` binds the Run and canonical fact
using the `art-execution-evidence-v1` domain. A changed fact under an old
key, a second declaration, a missing start or a native ID is invalid.
The event carries no usage, source anchor or input path. The writer and
`validate --base` reject a new root declaration appended to an existing
Run, even if the declaration claims the original timestamp.

The local projection stores the declaration separately from the harness.
Rebuild reads published events only. Missing declarations stay absent.
No request, child, model, price or work item is assigned by this
declaration. The v1 binding inputs of existing Runs remain unchanged.

#### Hosted request evidence

For a T3 Run, admit a native request and its `execution_evidence` fact
of kind `hosted_member` in one transaction. Codex and Antigravity keep the
native reader's key. Hosted Claude Code uses a derived message digest.
Each request remains the only measurement. Its evidence names that key and
binds the canonical event with the producer ID cleared. The same
observation from a second importer reuses the first registration time.
The evidence key uses the same Run-scoped digest as a declaration.

The fact carries the runtime, any safely observed engine version, the
Run-local agent reference, and separate opaque references to the provider
instance, native session and host threads. All agents share one host
root. T3 delegates have distinct host threads. A Claude Code delegate
has its own Run with a declared parent. Its `root` agent keeps the
delegate's own `host_thread`, and `root_thread` names the delegating
thread beside a delegation reference. The launches of that Run use the
delegate's thread. The parent is a required T3 Run in the same dataset.
Its children must agree on the delegating thread, and its own hosted
requests must match that thread, in either arrival order. The parent must
be present in the publication or its baseline. A first-level native
Codex delegate shares the host thread and root session, has its own
native thread and needs an explicit native parent. One agent cannot
silently change instance or thread. The file may establish a child before
the first request by the root. A contradictory parent, a missing member,
two owners or a changed request under a binding invalidates the Run.

For a [child with inherited history](sources/codex_desktop_jsonl.md#inherited-native-child-history),
verify both headers and the inclusive native boundary before projecting
the child's records. The local selection digest still covers the copied
prefix. Store a `codex_child_history` outcome with its opaque thread,
`first`, sorted `inherited` pairs of parent response and usage digests,
and the distinct child-scoped `compactions` in the selection. This
observation carries no usage or T3 launch. It must have a native child
binding. All of that child's request and tool positions must be at or
after `first`. Snapshots must agree on the boundary and inherited
responses. Within the Run, compare each copied response against its
siblings' copies and the original parent measurement when available.
Reconcile all native `planner_usage` readings of that parent response
before accepting either the copy or another reading. Reject conflicting
counts. A child request bound to this history cannot acquire a different
native reading through a single-header replay. Independent provider
receipts retain their usual reconciliation rules.
Resolve compaction gaps against admitted responses on that thread.

The incremental API retains duplicate Codex requests until it has
seen the entire batch. For a copied parent response or a request on
the inherited child thread, compare each replay with the original
member digest, which excludes the importing producer. Check committed
bindings even when the batch adds no rows. A mismatch rolls back all
writes, including any new bindings and idempotency keys.

For Codex, reserve the corresponding CLI thread anchor for the native
source and claim the response within the native thread. This blocks
ambiguous cross-format overlap and re-keying the same response at a new
ordinal. Matching identifiers alone cannot establish that two sources
are independent. A different provider instance cannot disambiguate a
collision in the native keys. Reject the overlap until it can be resolved.
The same claims apply in the transaction catalog and offline validation.
Independent data copies must pass validation together.
The projection checks each affected Run before rebuilding its member
index. Reports group the existing measurements by these bindings, never
their evidence rows. See [guarded T3 imports](cli-design.md#guarded-t3-imports)
for the private evidence boundary and limitations.

#### Revert history and measurement revisions

For a verified Codex revert, keep the original thread and session and
give the suffix an opaque log, predecessor and inheritance boundary.
The boundary binds the source instance, predecessor log and exclusive
ordinal and byte positions. Reserve each log position and reject cycles
and inconsistent origins across all Runs, including separately imported
suffixes. The new request key uses the scoped
response. The older ordinal key remains valid for its original request.
Never carry a cumulative endpoint across that branch. The exact native
evidence required is in [the Codex source contract](sources/codex_desktop_jsonl.md#reverted-threads).

A `planner_usage` observation carries the subject and six nullable
counters in [usage field order](../src/usage.rs). Fold active observations
field by field, including the original unless explicitly superseded.
An upstream revision references the original or a specific observation on
the same subject. Require a positive, increasing sequence and retain every
field disclosed by its predecessor. Competing successors both contribute
evidence. A disagreement withdraws the corresponding exact amount and
dependent estimates. It cannot undo the request. Replaying the original
file preserves its identity and the first registration time.

An inventory has one immutable identity in a closed Run. Resolve explicit
supersessions within that Run before comparing every remaining list.
Records targeted by earlier revisions stay in the log and earlier
snapshots. Unknown predecessors, cycles and reused IDs with different
contents invalidate the revision.

For an independently verified aggregate, constrain the same population
and cutoff. Add disjoint main and descendant contributions once and
compare them with the whole tree. Equal amounts cannot establish common
scope. A contradiction retains the maximum proven lower bound and leaves
the exact amount open. Unallocated tokens cannot supply a model, cost,
latency, completion state or request count. The
[coverage reader](../src/request_coverage/tokens.rs) accepts these constraints
from trusted Rust callers. ART exposes no T3 aggregate import.

#### Fixed members and changes

`member_change` is one immutable `execution_evidence` fact per batch.
Its owner is always the original Run. Each edit names one individual
request or tool attempt, the effective evidence key, its digest and
prior value, and the replacement value on the same axis. The initial
cursor binds the native record, owner and original assignment. A later
cursor identifies the preceding edit. Host and native thread references
use distinct namespaces. Source proof identifiers are opaque. The
review captures the original selection. No token, price or counter
is writable through a member edit.

Resolve changes in append order within each Run. Reject a second successor
of a cursor, repeated edits to one axis in a batch, repeated proof IDs,
unknown keys and stale digests. The original transaction can replay
after another change without becoming current again. Resolve edges
across Runs only after loading the dataset. Check the child's immutable
start, declared parent, runtime and any observed host thread against
the delegation and each selected native position. Reject cycles,
cross-dataset references and missing dependencies. Keep revoked endpoints
in the validation graph. Do not use registration time to choose a winner.

A single linked item supplies the default scope. Multiple links without
member evidence supply an unresolved pool. A fixed assignment is immune
to later `task_linked` records. Actor, phase and task bindings advance
independently. A withdrawal leaves that axis unknown. A replacement
needs new evidence. A correction can name an item in the same declared
repository after the Run has ended. It creates no Run link.
When the task cursor is withdrawn, keep the immediately preceding
recipients on that member until it is assigned again. Include its
unallocated amount once for those tasks and the original Run links.

The derived `member_scopes` projection uses only public records.
`member_tasks` indexes the original and corrected items, including
withdrawals. The report joins those records to the existing reconciled
request rows by original owner and key, once per selected population.
An explicit shared request contributes once to each recipient and once
to a union. A pool contributes only when the selection contains all
candidates. Comparison groups keep cross-boundary work separate. The
original Run view, request keys and v1 rework bindings stay intact.
For the current member total, walk the parent links of the owners still
in scope. A Run without a reading leaves the total open unless an ancestor
covers it or an agreed empty inventory proves the empty member set.
This check leaves the assigned subtotal intact. It cannot restore the
historical charge of an owner whose members have all moved away.
See [member attribution](cli-design.md#member-attribution-and-corrections).

#### Registration and continuity

A [transfer](cli-design.md#hand-off-a-worktree) writes the successor's
`run_registration` in its creation batch. Its start digest, predecessor
start digest, task, dataset, storage months, opaque session identities
and one-use release anchor bind the edge. There is at most one successor.
Validate both endpoints regardless of replay order. Registration conveys
no delivery, delegation, phase, counter baseline or retry claim. A
`work_result` handoff still requires the specific contributing members.

A prepared ticket in the local pointer reserves the reviewed prefix and
the successor ID before its single-file commit. The old pointer remains
in place until the final replacement. Recovery accepts an unchanged
prefix with later evidence, compares the successor if already durable
and reuses its ID. The data repository never requires two coordinated
file replacements. The pointer and release input stay local.

A [retrospective receipt](cli-design.md#register-missed-work) binds a
fresh ID to an inclusive range on a named source. A repeated anchor
with different proof or overlapping ranges on one stream cannot create
another Run. For a retrospective JSONL import the adapter reads only the
digest-checked slice. Under the writer lock a `backfill_import` fact binds the
original registration digest to the sorted, distinct producer-independent
digests of new measurement records. Each must already exist in this Run and
can be covered once. Replay checks the public record bindings without needing
the private file. It relies on the writer to attest the verified input.
An unrelated or earlier unbound measurement stays unverified. This rule
does not constrain the outgoing source of a handoff.

The administrative clock stays separate from the request
sample, attested boundaries, tool intervals and acceptance clock.

#### Work analysis

A `work_result` is a claim about one output of an item. Store the
original member keys, their immutable origins, opaque IDs for output
and evidence, and separate occurrence and registration times. The same
item and output must always refer to one storing Run and one set of
records. The evidence ID identifies a single observation. The writer
rechecks the reviewed selection, including the affected assignments.
Replaying an identical claim keeps the first registration time.

Resolve a reviewer or a receiving Run by its start, key and origin.
A historical reference needs a verified assignment to the same item.
An unresolved pool cannot establish that assignment. Rebuild checks
references across files independent of enumeration order. Handoffs form
acyclic chains per item with at most one predecessor and one successor
per Run. A parent and child cannot use a handoff to establish delegation.
Both endpoints must exist in the publication or on its reviewed baseline.

The current report evaluates both ends again. A reassignment can detach
a receipt. Delivery, adoption, review verdict and independence are
separate decisions. Keep opposing decisions visible. Require an explicit
independence attestation and a distinct known review or verification
agent. An agent that contributed to the output counts as a self-check.
Inspect repairs on the same item across all storing Runs, including
delegated work and bound repair links. Track participation in whole-Run
and request-level repairs separately from amount allocation. An active,
unchanged selection on a shared Run still identifies the repairer.
For a request link, check whether the task remains a candidate even
in the default pool. Moving the request away or revoking the link
removes that participation evidence.
Compare current labels as well as verified identities. For a native
Codex child use its provider instance and child thread. For a T3 root
or delegate use the instance, host thread and native session. A member
first recorded as unassigned needs a verified transfer to establish
delegation. Keep that proof for the covered member through later label
withdrawals and separate registrations of the same executor. Independence requires known
labels for the reviewer and all contributors to the output.
A verdict reached once its reviewer had begun such a repair counts as
a self-check. An earlier verdict keeps its standing.

Order the two by native times alone: the start, end and record time
that a source states for a request, and the start and end of a tool
call. Place the verdict at the later of its occurrence time and the
latest time of the cited record. The occurrence time is the operator's
statement on the clock of those records. It can move a verdict later,
never before the cited record. Place the repair at the earliest time
stated by any of its records. A tie is a recheck. So is a cited record
that belongs to the repair. A repair record without a native time leaves
an otherwise earlier verdict unordered. Count that verdict neither as a
self-check nor as independent. Registration time and arrival order never
decide. Historical cohorts retain their frozen acceptance evidence.
Keep the receipt with its original task even if all contributors move
away. Count it as detached in summary and detailed reports without
moving its former members' usage back to that task.

Project the same selected members by agent, phase, runtime, declared
entry surface, verified entry surface and reported model. A missing value
affects its own dimension. Keep request outcomes and tool attempts in
separate populations. Request retries and requests in a Run redo are
subsets of the total. Report their intersection and union separately
from tool retries. Repair links keep their original scope. Intersect
linked repairs with Run redos only when the selected links resolve.
An unresolved link leaves the overlap unknown. Never prorate elapsed
time from token shares.

For hosted work only a joined provider model and supported usage can
supply a reference price. Resolve configured and requested models in
two independent hypothetical estimates. Neither contributes to the
provider estimate or its lower bound. Keep source-reported cost on its
original basis. Reuse the same member population for comparison totals,
prices and per-acceptance rates once any group uses hosted evidence,
corrections, output evidence, explicit runtimes or model layers. Keep
the historical Run fields available. See the [evidence examples](cli-design.md#work-results-and-handoffs).

#### Outcomes and retry membership

A v3 `execution_evidence` record of kind `outcome` observes an existing
request, a retry edge, a tool attempt or a result for that attempt.
Validate all references over the complete Run
before projecting it, regardless of arrival order. An attempt belongs
to one scoped call and at most one request. A call and its attempts
have one Run owner. A separate tool retry edge can arrive later. Until
then the attempt counts without an inferred predecessor. Require
matching predecessors and an acyclic graph. Request retry edges connect
separate requests. They cannot supply a missing request or a tool result.

The private [T3 page reader](cli-design.md#plan-from-host-pages)
normalizes selected launch headers, local item references and
caller-authorized source names into the v5 timeline. Its pre-registration
plan has no Run identity or access to the store. Both paths use the
same native identity checks and segment boundaries. When targets are
provided, the partition also preserves previously measured owners.
Only the bound preview computes the selection for a write. Pages, paths
and local names stay out of events.

A public `t3_run` observation names one host launch through derived
thread, launch and provider references. The ordinal belongs to the
thread. `first` and `last` bound the expected work interval, including
other ART Runs. The sorted subject set may be empty until a source
becomes available. All measured subjects bind to the same root context.
A change of root engine, provider instance or native session requires
a new ART Run. An observation must
agree with the root declaration and cannot reassign a measured subject.
Both the launch and the thread/ordinal pair are exclusive across ART Runs.
A change of measured owner ends the previous segment even within the
same native session. A later backfill cannot reopen that segment.

An Antigravity launch can carry a sorted `planner` list. Each entry
joins an opaque step subject to its blinded response, tools and input
interval when visible, with the input position for ordering. Join these
observations across all Runs and batches before checking ownership.
A later input cannot fall between two steps of one launch. Two launches
cannot claim the same interval. A visible step without a measured
member supplies no request, owner, outcome or amount.

A task groups these observations by work item and T3 thread. Repeated
observations can fill a missing launch or extend a prefix. A hole between
the earliest and latest bounds, including a tail left by an interrupted
multi-file import, prevents an exact token total. This also covers
independent version 4 imports on either side of a missing turn. Between
disjoint intervals, a measured launch assigned to another work item
accounts for its ordinal alone. It cannot fill an explicitly selected
interval or supply any of its usage. Apply the same usage gaps to task,
member and comparison totals. Timing-only gaps leave token sums intact.
A missing-file observation reserves an interval without claiming its
requests. A later native restart can therefore fill the gap in another
Run for the same work item. The combined launch history must still
keep one consecutive native session segment per Run. A missing ordinal or
unverified intermediate launch breaks the proof of continuity. Check the
combined candidates against stored claims before writing the first file.
Recheck the history on incremental import, validation and rebuild,
including independent data copies. Derive member coverage from current
assignments while keeping the original task interval for each contributor.
No scope can prove what happened before the first bound or after the last one.
The per-Run detail joins unique member subjects to the same reconciled
measurements as the task report. No token count comes from a host summary.

The direct Claude transcript reader reserves an additional claim for
the public message digest. This prevents cross-reader double counting
without changing the original record. The hosted reader folds all blocks
of the same message before replacing its ID and drops the raw usage object.
Compaction calls follow the same rule with a digest of their request ID.
Both file rebuilds and incremental projection bind that digest to one
Run. A conflict rolls back the entire load or batch. The cache persists
the digest and its owner with the other admission checks.
A matched subset cannot prove transcript completeness. Distinct tool-use
IDs in one message cannot multiply the token amount.

A version 4 private T3 observation joins one host Run and provider
instance to a Codex root turn through a unique completed native item.
The CLI derives the ordered request witnesses from that turn and uses
the usual member and position checks. A [closed intervening root](sources/codex_desktop_jsonl.md#earlier-disconnects)
can establish separation from an earlier interrupted turn. This check
creates no claim or end event for either earlier turn.
The public `codex_turn` observation
references its first bound request and the ordered list of all root
requests in the selection. It stores derived host Run and
native turn references, the inclusive window, a closure flag and the
derived response references of any remote compactions. The activity
item and raw identities stay local. For ordinary non-reverted turns,
`prefix` records pairs of digests through the selected end. One digest
identifies the thread and ordinal. The second binds that position to
the blinded response and the presence and value of each usage field.
Use the original observation for a selected request with a subsequent
supplement. A prefix disagreement rejects the combined admission
before writing. Verified reverted histories use their separate branch
and response identities. Within one Run, keep an unchanged pair or
planner witness on the first launch that recorded it. Compare the full
value before reuse so a changed witness still reaches admission.

Reserve both references for the owning ART Run. Within that Run require
a one-to-one host Run and native turn binding, the same first position
and subject, no overlapping turns and no extension beyond closure.
Sort prefixes by end position on validation. Later prefixes must retain
all earlier compaction references and the earlier request sequence as
a prefix. Reconnect duplicates require agreement on usage. Rebuild the tail gap until a matching
closed observation arrives. A compaction gap requires its own measured
response in that Run. Neither observation creates usage or certifies
the population of requests.

For a guarded Codex selection, derive the logical call from the provider
instance, native session, native thread and verified call or item ID.
Use one initial attempt with the local label `native`. An extra attempt of
that call needs a verified retry edge. A `codex_tool_position` observation
reserves the original Desktop position or the verified post-revert log
position for that attempt. Its optional `desktop_call` digest binds the
same private ID and namespace as a direct import. A legacy locator
and its corroboration can coexist for the same attempt. Neither adds
usage. Another position in the same log can identify the same attempt.
Another call cannot occupy
that position. Reject reuse of one call ID across ambiguous branches.
Check the scoped attempt against a bound thread and any suffix boundary
on validation and cold rebuild.

A verified retry can retain the original tool's agent and runtime.
It does not inherit a request, phase or task from that edge. A tool
transfer requires its own position inside the delegation interval.
The parent request's position cannot establish this.

The verified launch supplies the agent and runtime for this thread.
The tool's request reference stays empty without an independent link.
A delegation for a tool must cover its own initiation positions.
A request's position cannot substitute for them. Keep all distinct
structured outcomes for the attempt. Pending or indeterminate observations
do not erase a terminal, and incompatible terminals resolve to conflict.

In a supported [Code Mode result](sources/codex_desktop_jsonl.md#guarded-tool-joins),
a wait may return a running cell. Record the wait as `nonterminal_poll`.
Its observation is resolved but excluded from terminal counts. The
script stays pending until a terminal is verified. A later wait can
supply the script's result without establishing the script's end time.
This state is valid only on a native Codex attempt and cannot supply a
request outcome or exit code.

When writing a new end, resolve observed tool attempts under the Run
lock. Require an explicit partial end with `unresolved_tool_results`
for pending, unknown or conflicting attempts. Preserve the original end
when late evidence changes the current report. A tool-only gap cannot
withdraw independent usage evidence.

For a scoped partial end, store the unresolved attempts in the optional
`run_ended.tool_gaps` array. Each item holds the opaque `attempt` anchor
and the state `pending`, `unknown` or `conflict`. Sort by anchor and reject
duplicates. A direct anchor binds the original Desktop ordinal entity.
A guarded anchor identifies the original attempt in the same Run. Never
store the native call ID, arguments, output or path. An empty array is
omitted and conveys no authority to release a declaration.

Validate the snapshot against the exact file prefix at the end, including
on a cold rebuild of a direct Desktop file. A supplement alone cannot
establish that the original call preceded the end. Native timestamps
can repeat, so timestamps alone cannot identify later receipts.
The projection binds each scoped end ID to a digest of the complete
typed event in the transaction that admits it. Check the digest before
skipping a duplicate, even after rebuilding or receiving later evidence.
An exact replay adds nothing. A different declaration, including adding
or dropping the scope, rolls back the batch. Keep the historical ID-only
rule when neither end declares a scope.

Keep a digest for each direct Desktop usage revision, even after a later
revision replaces its contribution to the report. Compare the typed record
including the required source anchor, adapter version and complete set of
missing responses. Only the importing producer may differ. A conflict on
any revision rolls back the batch on incremental import or file replay.

The unordered incremental API requires the named initiations and evidence
for each stated gap in the batch or the previous projection. Check the
merged Run's tool graph against the verified hosting records and request
digests or the corresponding meter scope before settling a gap. Both
readers check the native source, request scope, thread and root runtime
against the same hosted graph. A delegated child can use another runtime.
Check Codex meters against the CLI entry and any declared engine version.
Recheck existing attempts when a later declaration arrives. Reject a
contradiction in the same transaction. Recompute current reasons from
the merged attempts on every update. Remove the scoped declaration only
after all its members resolve. A later conflict restores that gap. Retain
the original end time, completeness, reasons and counts separately.
An independent request gap, an unscoped declaration and new outstanding
attempts remain visible.

Resolve distinct confirmed states before computing rates. Identical
evidence is idempotent. A terminal supersedes pending and unknown
observations. Different terminals conflict. Keep one interval per
attempt with consistent endpoints and leave disputed timing out of
the sum. Derive Antigravity planner latency from the first verified
start once every slot has one unambiguous start. This leaves the original
measurement unchanged. Outcome evidence never contributes token measurements.

For task reports, intersect request retry successors with active #103
Run redo members using the existing request references. Keep the v1
binding unchanged. Withhold an exact overlap if the selection is stale,
shared, indivisible or disagrees with a member amount or subtotal. See
[the evidence formats](cli-design.md#request-outcomes-and-retries).

#### Additional observations

Four kinds of `execution_evidence` refine coverage and models. A
`run_inventory` stores the upstream reference, root, closed interval and
sorted set of expected subjects. A `codex_sampling` fact records available
turn and sampling fields from a bound Codex 0.179.0 or 0.180.0 request. An
`openai_response` fact supplies the model or individual counters of an
existing response. A `gemini_response` supplies a model for a bound
Antigravity step after checking a separate response join. Only the
inventory may refer to unseen requests.
The CLI accepts a separate, minimal [private export](cli-design.md#independent-request-evidence).
For Codex the public subject binds the runtime-scoped provider instance,
native session and thread-scoped response. For Antigravity it binds
the instance, session and native planner request key. Raw identifiers
stay local. Different observations retain separate immutable identities
and times of first registration.

The cache indexes observations by Run, keeps the native request bounds
before deduction, and resolves supplements only for reporting. For each
field, take the one disclosed value if all witnesses agree. Omission
provides no value. Explicit zero participates. Conflicting values withdraw
the exact field and retain the largest observed lower bound. Apply subset
constraints again, then derive totals and reference costs. Cache reads
belong to input and reasoning belongs to output. A correction to usage
cannot create a request, change its native counter baseline, rewrite a
Run status or enter a v1 link digest.

Resolve configured, requested and provider-reported labels separately
through the embedded registry. A different selection and report for one
request count as a routing difference. Multiple canonical IDs in a single
layer of that request mean conflict. Neither condition changes another
request's attribution or its token count.

#### Direct Codex process observations

For [verified processes](sources/codex_cli_jsonl.md#verified-processes),
a `codex_meter` fact binds a direct CLI Run to a provider instance,
root thread, primary format and process. The two source anchors
reserve the thread against legacy and T3 overlap. A third anchor
identifies the metering scope across worktrees, business repositories
and Runs. It fixes the primary channel. A verified distinct instance
gets a distinct scope even when thread and response text coincide.
Launch ownership, execution IDs, native ordinals, response references,
the zero origin and each successor are exclusive claims. All cross-file
checks run under the writer lock and again in offline validation.

The append-only log separates exec turns, origin evidence, native
intervals and whole-Run inventories. Only normalized counters and
opaque references cross the evidence boundary. ART rebuilds
derived request rows in causal order. An endpoint from another business
repository enters only as context. Process chains are acyclic. Missing
or regressing fields cannot carry an endpoint forward. Adding a native
interval changes the workload projection independently of the raw CLI
endpoint. A late inventory affects request coverage alone. A CLI
aggregate has no model request identity in reports.

### 6.2 Source Anchor and Record Identity

Every adapter resolves a **source anchor**: the upstream ID of the
conversation, thread or session that the log belongs to. Each record then has a
**record identity** within that anchor.

| Upstream evidence | Record identity |
| --- | --- |
| Native event ID unique within the source | `(source, kind, native_id)` |
| Native ID that one record splits across models | `(source, kind, native_id, model)` |
| No native event ID | `(source, anchor, kind, logical_ordinal)` |

`logical_ordinal` counts records in the upstream log, or is a native step or
ordinal number when the source provides one. Byte offsets and line endings
never enter an identity.

If the log names no anchor, the import requires an explicit `--source-anchor`.
The adapter never substitutes a local file path, a producer ID or a random
value. An explicit value must agree with the upstream ID whenever the log or
its standard location names one.

One anchor can hold several independent executions whose logs each restart
their ordinals, such as Codex CLI `exec resume`. The execution is then part of
the record identity. The source names it, or the import supplies a stable
execution ID; only its digest is published.

The public anchor is `src_` followed by 32 lowercase hex digits, a digest of the
anchor namespace of the source and the upstream ID. The namespace is the
source's own name, unless its grammar names that of another source whose logs
describe the same upstream sessions: `claude_code_otlp` and
`claude_code_session_events` take the namespace of `claude_code_transcript`, so
all three give one session the same anchor. An execution digest is `exe_`
followed by 32 lowercase hex digits. Both are distinct types; a plain upstream
ID cannot take their place.

**One source per anchor.** All records that share a public anchor in the data
repository are of one source. Anchor evidence counts as the source of the
record it names. The writer checks the Run it writes and the other Run files,
and `art validate` the whole data repository. Both report
`anchor_source_conflict`. Two sources that describe one session record one
request under different identities, such as a transcript message ID and an OTel
request ID, so claims cannot catch the overlap. This rule keeps them from
counting one session twice and from filling the gaps of one with the other.

Two records with the same identity are compared on upstream facts only; the
producer is ignored. A missing anchor is compatible with a known one, because
the native IDs already identify the record. Two different anchors conflict.

#### Identity Encoding

A record identity is a typed value, and `ingest_event_id` is its one canonical
encoding:

- The encoding starts with the source, followed by `:`-separated segments that
  the grammar of the source defines, such as `<anchor>:<execution>:rec:<n>` for
  Codex CLI or `<anchor>:step:<n>` for Antigravity.
- A segment that carries upstream text, such as a native ID or a model name,
  escapes `%` as `%25` and `:` as `%3A`. A number is written in canonical
  decimal, without sign or leading zeros.
- Decoding is the inverse of encoding. A value that does not decode under the
  grammar of its source, or that does not encode back to the same text, is not
  an identity. The writer and `art validate` reject it; a parse failure is
  never treated as "no violation".
- The anchor inside an identity must equal the provenance anchor of the record.
- A request or tool entity ID is `{run_id}:` followed by the identity of the
  record that describes it. A revision describes the record it revises, so it
  shares the entity ID of that record.
- Anchor evidence is encoded as `anchor_evidence:` followed by the identity it
  corroborates. No source is named `anchor_evidence`, so evidence never shares
  a key with an upstream record.
- The records that ART itself writes for a Run are of source `art_cli`:
  `art_cli:<run>:run_started`, `art_cli:<run>:run_ended`,
  `art_cli:<run>:task:<work item>` and `art_cli:<run>:commit:<oid>`. The work
  item segment is escaped as upstream text, so `gh:illusion-tech/laneflow#1742`
  is written `gh%3Aillusion-tech/laneflow#1742`, and it must name a work item
  (section 6.5).

#### Claims

Each record makes **claims** in the whole data repository, derived from its
identity by one function:

- **Record claim.** Every record claims its identity.
- **Message claim.** A per-request delta that names its upstream message also
  claims that source and message. Cumulative readings make no message claim,
  because one message may report several readings.
- **Turn claim.** The usage of one model in one turn (section 6.5) also claims
  the turn, because the records of a turn have one identity per model.

A claim belongs to at most one Run file in the data repository. The writer
checks claims against the other Run files, and `art validate` checks them
across the whole data repository. Two Run files merged from different worktrees
that claim one message therefore fail validation. A message claim may repeat
within one Run file, though each source publishes one request record per
upstream message. So may a turn claim, for the models of the turn.

A Run has one file, in one dataset and month. The writer opens no new Run file
while a file of the same Run exists elsewhere, and `art validate` reports two
files of one Run, whatever records they hold. Both use
`run_recorded_elsewhere`.

A transcript message without a record that states `stop_reason` is a snapshot:
even alone, its values are lower bounds and no exact values ([Claude Code
session transcript](sources/claude_code_transcript.md)).

Each projected usage row is an upstream request, a turn or a Run usage summary
(section 6.5). A turn counts toward no request count or latency, and a summary
also toward no model statistics.

#### Anchor Evidence

A record identified by native IDs may first arrive without an anchor. When a
later import supplies one, the writer appends a `source_anchor_evidence` record
that names the record and its anchor. A third, different anchor is then
rejected, whatever arrived first.

Evidence is a record like any other: it makes its own claim and passes the same
rules. `art validate` requires it to name an existing record of its Run with
the same source, and to agree with any anchor that the record carries.

The projection gives such a record the anchor of its evidence, whichever
arrives first. A record imported without an anchor and imported again with one
therefore joins the records of that anchor.

#### Rules

The writer and `art validate` share one rule set.

**Record rules** check one record: event version, redaction, public anchor and
digest formats, identity decoding, anchor agreement between identity,
provenance and counter stream, entity binding, kind-specific requirements such
as an anchor on Desktop usage revisions, a registered harness, and:

- **Cost estimate.** A stated cost is finite and non-negative, and states its
  `cost_basis` (`invalid_cost`).
- **Counter shape.** A cumulative snapshot carries a counter stream key and a
  delta does not. The source of the key equals the provenance source, and its
  `owner_id` equals its anchor (section 6.3).
- **Native binding.** An identity that names a native event ID or message ID
  agrees with the record's `native_event_id` or `native_message_id`. A record
  of a source that identifies records by native event ID uses that ID whenever
  the record carries one. Locating a record by ordinal is allowed only when the
  upstream log gives it no native ID.
- **Retired sources.** A record of a source that ART no longer reads, such as
  `claude_code_stream_json` or `claude_code_otel`, or anchor evidence for one,
  obeys only the rules that every line obeys. The writer refuses new ones
  (`retired_source`, section 6.7).

**Data-repository rules** check records against each other: claim uniqueness,
one source per anchor, evidence targets, revision order, conflicting content
under one identity, and turns. Two usage records of one session-event turn never
hold the same usage (`turn_usage_conflict`): a record of the whole turn is the
only one, and a record of all that the main loop used excludes those by model
([Identity](sources/claude_code_session_events.md#identity)).

Every rule runs independently and reports a stable code, so one violation never
hides another. A batch that the writer accepts therefore passes `art validate`.

The projection applies the same record rules and rejects a batch that breaks
one, with three exceptions. It skips redaction and harness registration, which
never change a projected value, and the pairing of `cost_usd` with
`cost_basis`, so that historical records stay readable (section 3.5). It reads
usage through one typed view in which a cumulative reading without a stream key
cannot be expressed. Apart from the three exceptions, the writer,
`art validate` and the projection reach the same verdict on every record.

### 6.3 Counter Identity and Attribution

A cumulative snapshot carries a `CounterStreamKey` without a producer:
`(source, source_anchor, scope, owner_id, metric_name, dimensions_canonical, counter_start_time)`.

- `source_anchor` separates independent counters. Two logs with different
  anchors never share a stream, even when session, model and start time match.
- `owner_id` is the upstream anchor. The Run is attribution only, so one
  upstream counter continues across Runs and worktrees.
- `dimensions_canonical` holds only dimensions that start a new upstream
  counter. A Codex thread keeps one cumulative counter across model and
  reasoning-effort changes, so its key has no model or effort dimension.
- `counter_start_time` is the upstream start of the counter when the source
  reports one. Otherwise it is `"0"`, and the anchor alone separates streams.

The CLI adapter preserves an upstream `missing_initial_baseline` marker.
Projection also detects an unproven origin on ordinary Codex CLI readings,
including legacy snapshots. Both fresh and resumed processes emit
`thread.started`. No ordinary CLI reading attests to a zero origin.
The first observed value bounds the first growth. Later values can
establish differences within the same counter. A verified process meter
applies its own launch and resume evidence.

For v1 whole-Run link validation only, reconstruct the original shares
with the former origin rule and the five projected token fields. Keep
the recorded uncached input field as it stood. Report subtotals use the
current lower bounds. Reconcile live usage in the same read for both
whole Runs and request selections. Only the original projection enters
the link digest. Apply current overlap deductions and provider evidence
to candidates, linked subtotals and retry members. A disputed live
amount stays uncertain even when its original binding was exact.

#### Attribution Model

Each token field of an upstream counter only grows. Attribution therefore works
field by field, on the readings that disclose that field, and never compares a
reading as a whole:

1. **Groups.** Readings with the same value form one group. Groups are ordered
   by value.
2. **Growth.** The growth of a group is its value minus the value of the
   previous group. The first group grows by its value when any of its readings
   states that the counter started at zero; a reading that does not say so only
   lacks that evidence and never outweighs it. Otherwise the first growth
   ranges from zero to the first reading. A nonzero range carries the
   diagnostic `missing_initial_baseline`, even if another field later proves
   the growth.
3. **Owner.** The growth goes to the earliest reading of the group by upstream
   time: the end of the request when known, otherwise the recorded time. Other
   readings of the group add zero.
4. **Ties.** The earliest reading is not unique when times are equal or
   unknown. If the candidates belong to different Runs, the growth cannot be
   assigned. One candidate of each Run, the one with the smallest identity,
   reports the field as a range from zero to the growth, and the others add
   zero. All candidates are marked `partial` with `ambiguous_counter_order`.
   Candidates of one Run share the Run of the growth, so the Run total stays
   exact.
5. **Contradicting times.** When a reading is earlier than a reading of a
   smaller value, the groups between the two cannot be ordered. If their
   readings belong to one Run, the Run total stays exact. Otherwise one reading
   of each Run involved reports a range from zero to the growth over those
   groups, and the others add zero. Both cases are marked `partial` with
   `counter_order_conflict`.
6. **Unreadable data.** When part of the data repository cannot be read
   ([Scope](#scope)), readings may be missing anywhere in the stream. Every
   growth is then a range from zero to the growth computed from the readable
   readings, marked `partial` with `external_baseline_unavailable`.
7. **Invalid context.** A context record that breaks a record rule is not used.
   Its stream then follows rule 6, marked `invalid_context_reading`.
8. **Omitted fields.** A reading that omits a field the stream discloses is
   evidence about that field only through its time, as described below.
9. **Cost of the computation.** Each conflict region is computed once and
   looked up per group, so attribution stays near-linear in the readings of a
   stream.

Rule 8 works on windows. The counter grew from one value to the next after the
last reading of the smaller value and no later than the earliest reading of the
larger one. Readings at the same time have no proven order, so both ends of the
window are included.

- The growth belongs to the Runs that may have read the larger value first,
  never to a Run that only reported it later.
- When a reading of any other Run that omits the field may lie in the window,
  it may have seen part of the growth without disclosing it. The growth is then
  a range from zero, and the share of the omitting reading is a range up to the
  growth. Both are marked `partial` with `undisclosed_field_growth`.
- A reading of a value that gained no growth stays exactly zero.
- An omitting reading that may follow the last reading of the largest value may
  have seen growth that no reading discloses, so its share has no upper bound.
- Outside every such window an omitting reading saw no growth, and its share is
  exactly zero.

Omitting readings are indexed by Run and time, so each window visits only the
readings that may lie in it.

A snapshot states what the counter reached when it was read, not when the usage
happened. Coverage therefore never dates a share by its readings: a share and a
summary of its session are alternatives (section 3.2).

Derived fields are never attributed. A counter attributes the fields that its
readings disclose. The projection then closes each share under the semantics of
the source (section 3.2), so an input total that the semantics force follows
from its attributed categories. The proven lower bounds of all shares never add
up to more than the counter reached.

#### Cost Shares

A cost reading is attributed in the same way, in whole nanodollars. Each
reading is rounded to the nearest nanodollar, so the difference of two can
exceed what they state by up to one nanodollar. The lower bound of a cost share
gives that nanodollar up, so rounding never raises a lower bound.

In a chain of exact shares of one counter, each ending where the next starts,
the readings inside cancel, and coverage lets the whole chain give up one
nanodollar:

- A share joins the share that ends at the value it starts from only when every
  reading of that value belongs to the same Run. The growth between equal
  readings is then that Run's too, so the errors of the readings inside cancel.
- A share whose predecessor belongs to another Run, or follows a reading that
  only sets a baseline, starts a chain of its own.
- Readings of different Runs that round to the same nanodollar are distinct
  boundaries, and the growth between them may belong to another work item.

The chains are found in one pass over the shares. A stream whose readings state
different cost bases has no cost shares.

#### First Growth of a Resumed Counter

For a resumed counter, the first output value bounds its first growth from
above. A reasoning count disclosed at that boundary bounds it from below if the
reasoning group proves that entire prefix for the same Run. The two groups can
have different representative records. Without times, for example, unrelated
log items can move a later reading from ordinal 4 to 10. Its ID then sorts
ahead of ordinal 2, but both readings still state the same cumulative reasoning
count.

Reports reuse the attribution of the full stream, context included, and count
the proven reasoning prefix once, on the first output growth. The reading that
carries that growth may differ from the one that disclosed the prefix. Once the
Run is known, all other shares of the same output value have zero output growth
and therefore zero reasoning growth, even when a reading omits reasoning and
its time. Conflicting disclosures still prevent this deduction.

A prefix that fills the output ceiling proves the exact output. A larger
ceiling leaves a range. The proof is not possible with an absent ceiling,
uncertain ownership, unseen growth, conflicting readings, or a reasoning
increment from another Run or stream. A conflict caused solely by the choice of
the representative is removed for that record, and its other diagnostics stay.
Cached observations, projected shares and version 1 link bindings keep their
original values.

#### Joint Growth of a Work Item

A work item can prove the sum of several uncertain shares. For each field, the
proof starts from the groups and growth windows of the full stream, including
context and Runs outside the work item. An exact increment with several
possible owners counts once when the selection includes every candidate; a
later reader of the same value need not be present. A missing baseline still
limits the first increment. A tie alone is resolved this way, but a conflict, a
possible hidden increment or unavailable context is not.

The reports of a work item and its breakdown apply the proof to direct
snapshots that no ancestor summary can cover, and keep the cumulative end point
of each proven increment. A snapshot that discloses both output and reasoning
separates growth through those two values from growth after them. In each
interval the larger of the proven output and reasoning amounts counts, and the
disjoint intervals add up. Without a common boundary the two amounts may
overlap. The same test applies separately to each input subset, because cache
reads and writes may overlap.

For example, after a shared reading of 2 output and 0 reasoning tokens, a
reading of 3 reasoning tokens without output proves at least 5 output tokens in
all. If the first reading already included 1 reasoning token, the lower bound
is 4. If the whole counter grows by 1 while its subset provably grows by 2, the
work item reports `usage_field_conflict` and withholds the affected exact
total. Surplus output in another interval cannot resolve that conflict.

The report keeps the stronger of the interval bound and the original projected
lower bound. Any unresolved growth still prevents an exact sum. A stream
counted jointly contributes its tokens once to the work item. The original Run
shares, model observations, link bindings and `ambiguous_counter_order`
diagnostics stay intact, and the model of a snapshot does not acquire the joint
usage.

The result depends on the set of readings only. Line order, file order, import
order, batch boundaries, database reopening and identity spelling do not change
which candidates the work item includes.

#### Scope

Counter identity is scoped to the data repository, while reports are scoped to
one dataset. A projection of one dataset reads the readings of its streams in
the other datasets as **context**. Context readings take part in attribution,
so growth that another dataset saw first is not counted again, but they add no
requests to the report. A dataset without cumulative streams reads nothing
outside itself.

- **Locating.** The catalog (section 6.8) locates the Run files that hold
  readings of the referenced streams, so unrelated Run files are not parsed
  again. A reader's view indexes streams to files once, so locating visits each
  stream once.
- **Classification.** One function of the rule set, `rules::counter_class`,
  decides whether a record is no reading, a reading of a stream, or a suspect
  reading, whose key breaks the counter rules and may belong to any stream. The
  catalog and a direct scan both use it on fully decoded events, so both read
  only readings of the referenced streams and suspect readings. The file of a
  suspect reading is located for every stream. A line that no event decoder
  reads is unreadable in both.
- **Fallback.** When the catalog is missing, not ART's or cannot be read, every
  readable Run file is scanned instead, with the same result.
- **Admission.** Context records pass the same admission as local ones: event
  version and the record rules. Records that fail follow rule 7 above.
- **Unreadable files.** Readable readings are always used. When a directory or
  Run file cannot be read, the report does not fail; its streams follow rule 6
  above.

Why context could not be read or used is part of the projection and is stored
with it, so a reopened cache reports the same gaps.

### 6.4 Write and Projection Transactions

The store has a write layer and a projection layer. Both run in explicit
transactions and share the identity codec and the rule set.

**Write transaction.** The data repository has one write entry for Run records,
and a write transaction writes exactly one Run file. Appending to one file is
atomic, while appending to several files is not, so the transaction covers
exactly what can be committed atomically:

- **Begin.** A transaction names its Run (new, existing, or either), takes the
  ingest lock of the data repository, refreshes the local catalog (section 6.8)
  and opens the Run file under its lock. If part of the data repository cannot
  be read, claim uniqueness cannot be proven and the transaction does not
  begin.
- **Handle.** The transaction is the opened Run. Its queries and batches need
  no handle, so nothing that names the Run can outlive the transaction or reach
  another one.
- **Stage.** Staging applies the record rules, compares replays with existing
  records, adds anchor evidence and checks claims against the other Run files.
  Staged batches are private to the transaction.
- **Commit.** Committing consumes the transaction and appends the staged
  records, after it verifies that the file still holds the content read under
  the lock. A transaction commits at most once. A failed commit leaves the file
  as it was, so the same operation can be retried unchanged.
- **Exclusion.** Independent transactions exclude each other. A second
  transaction in the same thread fails at once. Other threads and processes
  wait for the lock, for up to 30 seconds.

**Projection transaction.** Applying a batch to the SQLite projection is
atomic: idempotency keys, facts, counter readings and the recomputed shares of
the affected streams commit together or not at all. The batch takes the
database write lock when it begins, not when it commits. Any failure, including
a failure of the final commit, rolls the batch back and restores the set of
streams awaiting recomputation. A retry on the same connection or after
reopening therefore equals one successful import into a new database.

Loading a dataset replaces the projection with the one that its current files
define, in one transaction. The projection is a function of the files present
at the load, never of what an earlier load saw. Ingesting a batch adds to the
current projection. Both entries apply the same rules, so a load equals
ingesting the same records in any order and in any batches.

### 6.5 Record Kinds and Revisions

The event model separates four kinds of usage record. They take the place of
exemptions keyed by source name:

- **Request record**: one upstream request.
- **Turn record**: the usage of one model in one turn, over a number of requests
  that the source does not state, as in
  [Claude Code session events](sources/claude_code_session_events.md). It is a
  delta, so turns add up like requests, but it counts toward no request count or
  latency.
- **Run usage summary**: usage that an upstream source reports for a whole Run
  or Run tree, such as a Codex Desktop usage summary. Reports weigh own usage
  against tree usage as section 3.2 describes. `run_ended` carries no usage or
  cost: `art run end` states how the Run ended, and `art report task` adds up
  the usage of the Run from its records.
- **Revision**: a record that supersedes earlier records of the same identity.
  It carries `revision_of` (the record identity) and a monotonic `revision`
  number taken from upstream evidence. The projection uses the highest
  revision. Equal revisions with different content are conflicts.

**Coverage proofs.** A `transcript_coverage` record is no usage record. It
states what one import of a Claude Code transcript file read in the range it
selected, in counts and digests only ([coverage
proof](sources/claude_code_transcript.md#coverage-proof)). It claims only its
own identity, which names its Run and the digest of what it states. Importing
the same content again therefore writes nothing, while a file that has grown
gets a new proof beside the earlier ones.

**Work item links.** A Run names the work items it works on in `task_linked`
records, one per work item, never in `run_started`. A work item is a GitHub
issue, or a pull request without one, written `gh:<owner>/<repo>#<number>`. A
Run links one or several work items, declared at the start or added later, and
an ended Run links at least one (`run_without_work_item`). Links are only
added, and only before the end (`work_item_after_end`). The record carries no
time, so linking a work item again writes the same record, which the writer
skips. Reports count a Run of several work items whole under each of them and
once in a summary.

**Dataset declaration.** A dataset records the work items of one repository,
which the data repository declares in `data/v1/datasets.json`. Every reader
therefore checks the same rule without configuration of its own:

- A work item of another repository fails in the writer, in `art validate` and
  for the `task_id` of PR and task records alike (`work_item_elsewhere`).
- A dataset without a declaration takes no record at all, linked or not
  (`dataset_undeclared`).

The declaration is maintained by hand and is no record; a change to it is no
appended data (section 6.1). [Work items](cli-design.md#work-items) describes
the file and every code.

**Sessions.** `run_started` names no session. The harness session that the
records of a Run come from is their source anchor (section 6.2), which binds
records to a Run through claims. A session ID generated by ART would state
nothing more.

### 6.6 In-place Range Import

A source that supports ranges imports a bounded part of its upstream log in
place, by upstream positions such as ordinals or steps, or by upstream times
such as the start of each Claude Code request. [Range
import](sources/ranges.md) and the source pages state the unit and bounds of
each source. Codex CLI logs and the Copilot sources have no range.

Copying or truncating a log to mark Run boundaries is unsupported. Disjoint
ranges of one log map to disjoint record identities, so importing them into one
or several Runs never double-counts.

Within one source and source anchor, an adapter describes each piece of
upstream usage by one record only.

For a [confirmed direct import](cli-design.md#confirm-a-direct-import),
the preview and writer use the same target-aware projection. Its local
digest includes the resolved file and dataset identities, Run declarations,
source selectors, actual boundaries, pending state and sorted event digests
with producer identity removed. Codex Desktop binds the cumulative prefix
through the upper bound. Claude Code session events bind the baseline and
final readings of each selected turn. The writer takes the lock before reading
the source, compares the projection and stages those events. Registration,
cross-Run checks, duplicate handling and the redaction gate still run.
Local digests and private inputs never become events.

### 6.7 Schema Version and Existing Data

ART reads and writes `schema_version = 3` for Run records and ships no
converter. What a maintainer does with older data depends on what wrote it:

| Records | Treatment |
| --- | --- |
| v2 | Converted once to v3 |
| v1 | Collected again from the private upstream logs |
| Preview builds | Collected again where `art validate` reports `preview_record`; `null` fields on `run_ended` stay |
| Retired sources | Kept in their Run files and never read as usage |

Do this work in a separate copy of the data repository, and replace the
published files only after the reports have been compared.

#### Converting v2 Records

v3 changes only how a Run names its work items. `run_started` has no
`session_id` or `task_id`, and each work item is a `task_linked` record
(section 6.5). Every other record keeps its v2 shape, so v2 records are
converted, not collected again:

1. Write `data/v1/datasets.json` with the repository of each dataset.
2. In every Run file, set `schema_version` to 3 on every record, records of
   retired sources included, and remove `session_id` and `task_id` from
   `run_started`.
3. For a `task_id` that was not null, insert one record right after
   `run_started`, with the `task_id` escaped in its identity as in section 6.2:

   ```json
   {"schema_version":3,"ingest_event_id":"art_cli:<run>:task:<escaped task_id>","native_event_id":null,"run_id":"<run>","recorded_at_ms":null,"event_type":"task_linked","task_id":"<task_id>"}
   ```

   A Run without a work item of its dataset's repository is no record of that
   dataset. Move it out of the data repository rather than invent a link.
4. Run `art validate`, without `--base` because every record changes. Compare
   the reports with the copy taken before, and only then replace the published
   files in one change.

#### Collecting v1 Runs Again

ART reads no v1 Run record, and the core layer has no v1 compatibility rules. A
Run whose upstream log is no longer available, or was written by an engine
outside the supported range, is not converted; the v2 release notes list such
Runs.

A Run is collected again under its original identity, because commit trailers
and PR records name its ID:

1. Read the identity and outcome from the v1 `run_started` and `run_ended`: the
   Run ID and month, work item, role, harness and its version, parent,
   `base_oid`, start and end times, status, completeness, gap reason and known
   wait. ART does not read them; the operator does.
2. Delete the v1 Run file, then rebuild the ended Run with
   [`art run restore`](cli-design.md#run-lifecycle-art-run). It writes
   `run_started`, the work item links and `run_ended` with these values.
3. Import each private log with `--run` and the log bounds saved for it or
   verified in it, as explained below. Link the commits of the Run with
   `art run link-commit --run`.
4. Compare the reports with the copy taken before, explain every difference,
   and only then replace the published Run file.

The bounds of an import are never the start and end of the Run; those serve
only the restore. The request that started the Run usually began before
`started_at_ms`, and a range selects a request by its start. A Run start as the
lower bound therefore drops that request, with nothing pending to show it. A
Claude Code transcript takes the time of the task's first prompt or of the
verified first request, a Codex Desktop log its native ordinals, and an
Antigravity transcript its steps or request times (see the ingestion guide of
the Skill).

#### Records of Preview Builds

Preview builds wrote records before the v2 record shape was fixed. ART does not
convert them.

**`model_id` on request records of current sources.** `art validate` reports
such a record as `preview_record`. To recover the Run, delete exactly the lines
that `art validate` reports as `preview_record`, each named by its file and
line, collect the Run again from its private upstream log, compare its reports
with the copy taken before, and only then replace the published Run file. Never
select lines by `model_id` alone: records of retired sources carry it too and
need no deletion. They were written under the whitelist of their time, where
`model_id` was a required string, and `art validate` reads them against it
(section 4).

**`usage_summary`, `raw_usage`, `cost_usd` and `cost_basis` on `run_ended`.**
Preview builds always wrote them as `null`. Every reader of a Run file
(`art validate`, the writer, reports and `sync rebuild`) accepts such a `null`
field in place, because it states nothing, and rejects any other value with its
file and line.

#### Records of Retired Sources

Records of the retired sources `claude_code_stream_json` and `claude_code_otel`
stay in their Run files and are never read as usage. They claim only their own
identity, join no anchor and are no counter reading, so no report of any
dataset reads them. The writer writes no new one.

Each marks its Run with the usage gap `retired_source`: the Run is not
complete, and the exact totals of its tree are unknown. `art validate` lists
the records as notices. Collecting the Run again from its original session
transcript restores the observed usage beside them, and nothing is deleted
([Claude Code session transcript](sources/claude_code_transcript.md)).

### 6.8 Local State: Ingest Lock and Catalog

Each data repository has a local state directory `.art/` at its root. It
ignores itself through its own `.gitignore`, and nothing in it is published.

- **`ingest.lock`** serializes write transactions. It is an operating-system
  file lock, released when its process exits, even after a crash, so a stale
  lock file never blocks later imports.
- **`metadata.lock`** guards the writes of PR records and work item links of
  all datasets ([Lock files](#lock-files)).
- **`catalog.sqlite`** is a rebuildable cache of which Run file holds each
  claim, each source anchor and each counter stream.
- **`checkpoints/`** holds private, versioned progress for opted-in
  [incremental imports](cli-design.md#resume-a-checkpointed-collection).
  Each dataset has a separate journal. The writer records hashed source
  identities and content fingerprints, task and Run IDs, a prefix digest
  for each committed Run, bounds, pending counts and gap codes.
  Raw paths, pages, tool arguments, selection tokens
  and conversation text stay out. Deleting the catalog leaves progress
  intact. Publishing or rebuilding JSONL does not transfer the journal.
- **`checkpoint-owners/`** holds a checksummed set of hashed Run IDs per
  dataset. The writer adds owners before recording their first intent.
  If the journal becomes unreadable, the set can exclude unrelated Runs
  from its checks. It cannot prove coverage. If both files are damaged,
  ART cannot exclude any Run.

The ingest lock protects the index and journal updates. After staging,
the writer atomically records the batch intent with the expected Run
length and digest before appending each segment. It advances
the committed segment count under the same lock after each Run commits.
The last update promotes the batch to confirmed ranges. A failed update
leaves the earlier state available. Replaying the interrupted batch uses
the original owners and normal event deduplication, including when a Run
committed just before the process exited. A matching JSONL prefix proves
that a prepared segment reached the Run, even if its confirmation failed.

On an intent write error, ART compares the verified journal with its
original and proposed versions. The owner index alone cannot prove
an intent. Once ART saves an intent, a failed Run commit checks the
original bytes under both locks. A change or read error leaves the
record step unknown. The writer retains the intent for recovery.

Before resuming or declaring a
complete end, ART checks that each owner's JSONL still contains its
committed prefix and that later task links stay within scope. Other
owners can link commits or finish independently. An ended T3 owner can
replay a range within one of its recorded segments, including a segment
of the interrupted batch. Replaying never rewrites a Run's declaration
or reclaims a launch assigned elsewhere.

Each segment distinguishes primary source keys from optional diagnostic
keys. The primary keys stay fixed per owner. The first confirmed
diagnostic file for a launch binds its key to that launch. A replay
that omits the file preserves both its binding and its fingerprint.
After T3 headers expire, a replay may omit leading segments whose
commits ART verifies. The remaining suffix must keep the same order,
owners, ranges and input bindings. A missing launch retains the last
verified state for that owner, including any pending tool result.
Previously unseen launches remain gaps.

If the entire interrupted batch has been written, ART verifies its
prefixes before checking the next T3 window against the recovered
owners. If any writes are unproven, a new window strictly after the
batch can defer them. The preview binds the intent, the verified
prefix and the deferred ranges to the selection. The writer repeats
that decision under the ingest lock and atomically saves it with
the new intent. Recovery by itself never changes progress on disk.

Deferred ranges keep their original owner, source keys and fingerprints
separate from confirmed coverage. They remain in the owner index and
block a complete end, including when an earlier import covered the
same positions. A later backfill can split the outstanding range.
Overlapping windows leave unseen launches deferred. The original
bindings still apply to each remaining piece. Separately bound child
imports use their own evidence and cannot advance the root thread's
launch intervals. The
journal checksum detects accidental damage. It provides no authorization.

#### Local draft receipts

A local disposition leaves the original Run JSONL in place. A version 1
receipt in `.art/drafts/<RUN_ID>.json` is the durable local decision to
exclude that Run. **Preserve this directory** when rebuilding a cache.
The receipt holds the original pointer, a digest of the worktree Git
directory, the declared repository, disposition, length and digest of the
original records, a digest of pending evidence, and the confirmation.
A resume in progress also names the verified first task. The receipt
contains local metadata. It never belongs in a published record.

Two walks serve different purposes.

- Validation and the writer's claim catalog see all source records. Moving
  a Run away from that walk would free its request, anchor and counter
  claims on the next refresh. Ordinary transactions check for a receipt
  under the ingest lock, even for an explicit Run in another worktree.
  Before refreshing the catalog, the writer walks the receipts and verifies
  every original Run. A missing file or a valid but shorter prefix would
  otherwise let the catalog drop existing claims. Restore the original
  evidence before retrying.
- Reports, cache projections, comparison evidence, cross-dataset counter
  context, Codex meter context and publication omit drafts. Readers verify
  the original prefix and owner before excluding it. An invalid receipt
  or altered Run stops the read. A new process can reconstruct this view
  from the receipts and JSONL without a warm SQLite catalog.

An independently linked T3 child can precede or follow its parent's
disposition. During the same source walk, extract the start fingerprint,
parent ID, T3 flag, root runtime and thread anchors from each verified
original prefix in this dataset. Keep them in private `projection_state`
for delegation and ancestry checks, including incremental replay after
reopening the cache. Rebuilding replaces these witnesses atomically with
the rest of the projection. They create no Run, member, usage or link rows
and cannot satisfy a work result, registration or publication dependency.
Ownership has a wider scope than delegation. As the reader verifies the
original prefixes across the data repository, it feeds their events into
the same native ownership checks as visible files. It also reserves the
Run IDs and digests of record, message and turn claims. These checks do
not depend on the presence of a visible Run or a delegation edge. The
optional first task link of an interrupted resume is outside the prefix.

The reader checks visible files against those reservations and saves the
combined admission state in the same SQLite transaction. Incremental
batches use that snapshot even after reopening the cache. A draft owner
cannot submit new events. A different owner cannot take a reserved
position, even with a different revision ID. Conflicts roll back the
entire load or batch. The reservations supply no counter readings, usage,
links or publication evidence.

The [local draft commands](cli-design.md#local-drafts) preview without
writing. Confirmation rechecks the exact scope under the worktree lock,
data repository ingest lock, Run lock and pending lock, in that order.
A prepared handoff, deferred Run, existing link, terminal event or
nonmatching CLI start prevents release. The operator must verify actual
executor ownership. A filesystem receipt cannot establish that fact.

| Durable state | Next step after interruption |
| --- | --- |
| Release receipt and original pointer | Recheck the same confirmation and clear only that pointer. |
| Release receipt without its pointer | Release is complete. A successor owns its own pointer. |
| Resume receipt with the first task | Append exactly the deterministic task link. Accept only the original bytes or those bytes with that one link. |
| Resume receipt and matching link | Activate the original pointer in an idle worktree or verify the already restored pointer. |
| Resume receipt, link and pointer | Remove the verified receipt last. Ordinary writes and reporting can resume. |

Confirmation tracks the receipt, first link, pointer and final removal
separately. On an I/O error, read back the affected target before calling
that step failed. If the prior state cannot be verified, report an
unknown step. An earlier durable receipt still makes the operation
partial. A retry distinguishes verified earlier steps from new writes.

No operation rewrites published events. An end or publication still
requires a work item. Neither disposition discards pending evidence or
authorizes log access. An abandoned Run can be recovered if the work later
receives a real issue or pull request.

#### Lock Files

Four locks have a lock file, which exists only while the lock is held. Its
existence keeps out releases up to 0.10.0, which know no other sign, and ART on
another system that reaches the same files. Each holder also holds a guard, an
operating-system file lock that ends with the process:

| Lock file | Protects | Guard |
| --- | --- | --- |
| `<git-dir>/art/active-run.json.lock` | The active pointer of the worktree | `active-run.json.lock.guard` beside it |
| `<config-dir>/.art-config.lock` | The user configuration and `producers.json` | `.art-config.lock.guard` beside it |
| `.<RUN_ID>.jsonl.lock` beside the Run file | One Run file | `.art/ingest.lock` |
| `.art-metadata.lock` in the directory of the dataset | PR records and work item links | `.art/metadata.lock` |

With [`--expect-run`](cli-design.md#guard-a-write-to-the-active-run) the
writer takes the worktree lock first, reads the pointer under that lock
and checks that the requested Run owns it without a pending handoff.
For links and imports the resolved target retains the lock across source
processing, the write transaction and local pending updates. The Run
transaction verifies the original start and rejects a terminal Run.
End and defer retain the lock through pointer cleanup. Each linked
worktree has its own lock. Explicit `--run` selects a destination
independently of this check.

- **Take.** ART takes the guard first and then creates the lock file with its
  mark in it: a version, the operating system, the identity of the guard file
  and the process ID. The mark is written to a file with a random name beside
  the guard and then linked into place, so the lock file never appears without
  it. The release removes the lock file first and the guard last.
- **Take over.** If the lock file exists although ART holds the guard, a mark of
  the same operating system and the same guard file proves that a killed process
  left it, and ART takes it over in place. Any other content is refused as
  `lock_unverified`, an empty file included.
- **Operating system.** Windows and WSL do not see each other's file locks, so
  the guard proves nothing about a holder on the other side. The data
  repository, the Git directory and the configuration directory must lie on file
  systems with file locks. Do not write to them from two computers at once.
- **Guard file.** Two data repositories can reach one record directory through
  [links](cli-design.md#linked-record-directories), and each has an ingest lock
  of its own. A lock is therefore taken over only from the data repository that
  its holder used. The identity is the volume and file number. Where a file
  system states none, or gives a file another number after a remount, ART
  refuses the lock instead.
- **File systems without hard links**, and a lock file on another mount than its
  guard. ART creates the lock file there and writes the mark into it. A process
  killed between the two steps leaves an empty file, which has to be
  [deleted by hand](cli-design.md#startup-and-failure-recovery).
- **Published directories.** The guards lie outside `data/`, and stay in place.
  A write also removes the lock files of other Runs in its directory whose mark
  names the guard it holds. A Run whose start was killed is not written again
  and would keep its lock file otherwise.
- **Interrupted start.** `art run start` adds the pointer it is about to publish
  to the mark of the pointer lock. Until then, nothing else in the worktree
  names the Run ([failure recovery](cli-design.md#startup-and-failure-recovery)).

A process that is killed while it replaces a file or takes a lock can also leave
its temporary file, `.art-tmp-…` beside the target or `….new` beside the guard.
ART never reads such a file.

#### Catalog

The catalog is keyed by the path of a Run file relative to the data repository,
stored losslessly as the platform's native path bytes. A refresh parses a Run
file again when its fingerprint changes and forgets files that are no longer
listed, so it follows Git checkouts, merges and rebases. The fingerprint and
contents of a file are written in one SQLite transaction.

**Version.** The catalog version covers its layout and every rule whose result
it keeps for an unchanged file: what the claims, anchors and streams of a line
are, and whether a line can be read. A writer rebuilds a catalog of another
version and a reader does not use it, so a rule change never leaves results of
the old rule behind. A unit test pins what representative lines are indexed as
under the current version.

**Writers.** Only writers change the catalog. A writer refreshes it when its
transaction begins, while it holds the ingest lock and over a complete view of
the data repository, so the claims it checks stay as it read them until it
commits. A Run file that cannot be read, or a line that no event decoder reads,
fails the write as it fails `art validate`, and the refresh is rolled back.

**Readers.** Content alone cannot tell a file caught while it is replaced from
a real edit, so nothing that a reader sees reaches a writer. A reader opens the
catalog read-only in one transaction, takes the entries of files whose
fingerprint is unchanged and indexes changed files in memory
(`catalog::StreamView`). Its view lists the parts of the data repository that
it could not read or classify. A projection accepts such an incomplete view and
reports the affected streams as partial (section 6.3); it opens no lock.

**Fingerprint.** It consists of the file length, modification time, file
identity and status-change time:

| Platform | File identity | Status-change time |
| --- | --- | --- |
| Unix | Device and inode | `ctime` |
| Windows | Volume serial number and 128-bit file ID | NTFS `ChangeTime` |

Replacing a file, by rename or `ReplaceFile`, changes its identity. Writing in
place advances its change time.

#### Cache Recovery and Ownership

Damage to a cache never blocks a write. When a writer that opens, refreshes or
queries the catalog finds the SQLite file damaged or not a database, it removes
the file, rebuilds it from the Run files and runs the operation once more. A
reader that finds the catalog unusable scans the Run files. The projection
cache applies the same rule.

Only a cache that ART created is removed. Any other file at a cache path, such
as a Run file passed by mistake, keeps its bytes, and the caller gets an error.
Ownership is decided before anything writes, whatever the layout version says
(`cache_file::ownership`):

- **Marked caches.** Each cache kind writes its own SQLite `application_id`,
  `ARTC` for the catalog and `ARTP` for the projection. Recovery reads it from
  the raw file header, which stays readable when other pages are damaged.
- **Unmarked databases.** A database without a mark is reset only when it
  consists of CREATE statements that ART issued for that cache kind before it
  marked its caches, and its tables include every table of at least one
  complete layout. The statements and table sets come from the Git history of
  ART (`cache_layouts.rs`). Statements are compared as SQLite stores them, with
  comments and spacing normalized, so types, keys, constraints and generated
  columns all count. Only SQLite's own objects, whose names start with
  `sqlite_` in any case, are left out of the comparison.

Opening a current projection needs only a reader. To initialize or replace a
layout, ART acquires the SQLite writer lock and checks the version and ownership
again. Another opener may already have created the layout and ingested records.
If a reset is still needed, ART drops the previous objects and commits the
ownership mark, version and new schema together. A failed build rolls back.
The CLI never deletes a `--db` path itself. Loading records replaces the
projection in a separate transaction.

#### Trust Boundary

The catalog defends against concurrent writers and ordinary repository
operations, not against a local user who forges file metadata, for example by
setting a change time through the native NT interface. JSONL stays the sole
source of truth: `art validate` always checks the whole data repository without
the catalog.

#### Git Directory State

The Git directories of the business repository hold the local state of open
Runs. Like `.art/`, nothing in them is published. Each file holds local paths.

| File | Content | Lifetime |
| --- | --- | --- |
| `<git-dir>/art/active-run.json` | The active pointer of the worktree; each worktree has its own, so a Run is ended where it started | Until an end, transfer, deferral, verified cleanup or local disposition releases it |
| `<git-dir>/art/pending/<RUN_ID>.json` | What the last import into an open Run left pending, per reader, file and range; `art run end` checks a declared end against it | Belongs to the worktree that imported; retained across local disposition until the Run ends, a deferral takes it or the worktree is removed |
| `<git-common-dir>/art/deferred/<RUN_ID>.json` | The deferred record of a Run whose end waits until its session stops (`art run defer`) | Until the Run ends; it outlives the worktree that wrote it, and every worktree of the repository reads it |

`art run finalize` imports the ranges of a deferred record again and ends the
Run in one transaction. No other import of the repository writes into the Run
meanwhile (`deferred_run_import`).

Each deferred record has its own operating-system file lock. Every end of the
Run in the repository takes it, so one process at a time defers, closes or ends
the Run, and a crash leaves no lock behind. The locks of the pending records
work the same way.

### 6.9 Multi-source Merge

Some harnesses expose the same session through several readers. Copilot has an
OTel trace stream and a persisted event journal. Each reader is an
**observation channel**, never an accounting source of its own. A channel
produces whitelisted evidence. One canonical merge turns that evidence into at
most one counted request, one counted tool and one Run ownership.

A **primary meter** is the channel whose records become the counted facts of a
session. A **key scheme** is how that meter derives a call identity, such as a
response ID or a trace and span pair. The scheme is fixed with the meter, and a
generation that changes it needs a new registration.

- **One accounting source.** Every counted fact of one session anchor uses one
  canonical accounting source. A channel name is evidence metadata and never
  changes the anchor namespace, so it cannot bypass the rule of one source per
  anchor.
- **Registration.** The first canonical fact registers the primary meter and
  key scheme of the session atomically, in the same transaction. Every later
  Run, worktree and overlapping range reuses that registration. A second meter
  yields `copilot_primary_conflict`, and a different key scheme
  `copilot_primary_key_conflict`. A session never switches its primary meter.
- **Stable keys.** A published canonical call key never changes. A strong ID
  that arrives later becomes an alias, never a new entity, and a replay of the
  old key still resolves to the same request.
- **Secondary channels.** A secondary channel may corroborate a fact, detect a
  conflict, fill an unknown field through field evidence, and report a missing
  or late call. It never adds a request count, a usage delta or a second claim.
- **Joins.** A join across channels uses only a strong association that the
  generation proves, such as a matching `apiCallId` or a verified accounting
  mapping. An interaction ID, a message or event ID, a time, a model or a token
  tuple may rank candidates but never proves that two records are one call.

**Field refinement** merges immutable field evidence, not a local revision
counter. Each piece of evidence carries a stable ID, a field semantic, a value
or bound and whether the value is known. Two worktrees may write compatible
evidence independently, and the projection joins it deterministically. Only
field evidence can turn a `null` into a value. The merge never rewrites a
history line, never creates a second request under another key, and never
treats a private cursor as the only ledger.

The merge narrows bounds and never overwrites a value:

| Existing | New evidence | Result |
| --- | --- | --- |
| unknown | unknown | unknown |
| unknown | lower bound `>=N` | lower bound `>=N` |
| `>=N` | `>=M` with `M > N` | lower bound `>=M` |
| `>=N` | exact `M >= N` | exact `M` |
| exact `N` | `>=M <= N` | exact `N` |
| exact `N` | `>=M > N` | conflict |
| exact `N` | exact `M != N` | conflict |
| same value | same value | corroboration |

In the projection, a conflict withdraws the exact value of the field, keeps the
larger lower bound and marks the request with `usage_field_conflict`, whatever
the order in which the evidence arrived.

Different semantic fields merge separately even when their numbers match, so a
requested model and a resolved model that differ are legal.

A whole batch is rejected, or a stable public conflict is recorded, when:

- the same native ID carries incompatible constraints for one semantic field;
- a tool ID changes state;
- an overlapping range disagrees on a usage delta;
- a shutdown aggregate is smaller than the admitted deltas;
- another Run already owns the request;
- a one-to-one alias connects several calls;
- a session tries to register a second primary meter or key scheme.

The per-source identity grammar, the record keys and the evidence that each
reader contributes are on the source pages
([`copilot_otel`](sources/copilot_otel.md),
[`copilot_session_journal`](sources/copilot_session_journal.md)).

### 6.10 Acceptance

The model holds when all of these are true:

- Importing one log once, after each append, in disjoint ranges, or from a copy
  on another path or machine yields the same report. Request counts in JSONL
  equal those in SQLite.
- For sources with native IDs, importing a head-truncated copy, or importing
  under another producer, never double-counts. Different content under one
  identity is a conflict.
- Two independent logs count separately, even with the same session and model.
- Rebuild results are independent of line order, batch boundaries and database
  reopening.
- A Run that holds only records of a retired source reports its usage as
  missing. Once the original transcript is collected into it, it reports each
  request and tool once. A retired record in another dataset changes no report
  (`tests/retired.rs`).

## 7. Publication (`publish.rs`)

`art publish` sends the records of one work item, or of one Run, to the remote
of the data repository. Collecting, ending a Run and `art sync` never publish;
a project that does not share its records never calls it. The [CLI
contract](cli-design.md#publication-art-publish) describes the command.

### Selection

A work item selects every Run file of the dataset that links it, shared Runs
included, with the PR, task and link records whose `task_id` names it. A Run
selects its file. Every selected Run must have ended and link a work item.

The bytes that were selected are the bytes that are compared, checked and
committed. A file is checked at its path through the layout, and compared and
committed at the path that Git tracks. The two differ where a section links to
an archive.

Every changed publication must match its dry-run selection. One digest
covers both paths and the bytes of every selected file in logical path
order, plus the resolved baseline and destination, dataset, unit, merge
options and the PR branch head, including an absent branch. Member graph
checks add constraints to this same selection. The
writer rechecks the remote and baseline before pushing. The selection
establishes neither approval nor validity of the resulting repository.

### Baseline Checks

Several agents may write to one data repository, which also holds records that
are not yet published, so publishing never changes its branch, index or files:

1. Fetch the baseline branch of the remote.
2. Compare the selected files with the baseline. A file equal to it, line ends
   aside, is not published again; when every file is equal, there is nothing to
   publish. A Run file must extend the records that the baseline holds.
3. Add a detached worktree of the baseline commit in the system temporary
   directory, and copy into it only the files that differ.
4. Run the full validation and the baseline check of section 6.1 in that
   worktree, on exactly what the commit would hold.
5. For a push, commit there, remove the worktree and push the commit.
   For reuse, compare the staged tree with the fetched head as described below.

A publication therefore passes the checks that the CI of the data repository
runs, and a rewritten record stops it before anything is pushed.

### One Branch per Unit

Through a pull request, a unit (a work item or a Run) always uses the same
branch, and the open pull request of that branch is reused.

- **Lease.** The head of the branch is fetched before any file is read and is
  the lease of the push. A publication that lands in between makes the older
  push fail instead of being replaced.
- **Nothing is dropped.** Whatever the branch changed since it left the
  baseline must survive. The files published now must extend its Run files, and
  its other files must already be in the baseline, so records pushed from
  another clone are never dropped.
- **Reuse without a push.** Matching records only identify a possible retry.
  Another writer could have committed them without checking ownership across
  Runs. ART repeats the checks above on the reviewed baseline and snapshot,
  then compares the entire staged Git tree ID with the tree ID of the fetched
  head. A mismatch stops the retry before any forge call. After checking
  permissions ART rechecks the destination, baseline and unit head. An earlier
  confirmation can never authorize replacing a different head.

### Pull Requests and Credentials

- **Auto-merge** is turned on only while the head of the pull request is the
  commit of the publication. Once on, it stays on for later pushes of anyone
  with write access, so later publications of the unit merge too once their
  checks pass. The report gives the state that the forge reports, not the one
  requested. GitHub turns it on and reports the merge queue only through
  GraphQL: asking for auto-merge where GraphQL is unavailable stops before the
  push, and a merge queue that cannot be read is reported as unknown, never as
  empty.
- **Before an update.** A push to a branch that already exists changes every
  open pull request from it. Each one in the data repository must be known not
  to merge on its own (auto-merge off and not in the merge queue); asking for
  auto-merge allows that only for the pull request into the baseline, the one
  it is turned on for, and one whose merge queue cannot be read stops the push
  either way. A fork can have pull requests from its branches in other
  repositories of its network, which its list does not show, so an existing
  branch of a fork is never updated. A repository that is not a fork can have
  such pull requests in its own forks. ART does not detect these; finding them
  is part of the review before a publication.
- **The branch's own pull request** is one whose head is that branch of the
  repository itself, never one of the same name in a fork, and the one reused
  or opened must show the commit pushed.
- **One endpoint.** Git must push to the repository the forge is asked about,
  where the forge reaches it: every fetch and push URL of the remote is HTTPS
  at its default port or SSH, since `gh` reaches a host's API only at its
  default HTTPS endpoint, and every push URL names the repository of the fetch
  URL. Messages show these URLs without anything that could authenticate.
- **Errors after the push** keep the report of what was done, and say when it
  is not known whether a pull request is open.
- **Credentials** stay outside ART. `git` pushes. `gh`, behind the `Forge`
  interface, opens pull requests and turns on auto-merge. Each uses the login
  that the user already has, and every `gh` call names the host of the remote.
  The repository check before the push and the lookup, opening and reading of
  pull requests use only the REST API (`gh api`), so a session that may call
  REST alone can publish through a pull request.
- **A dry run** fetches nothing and writes nothing, locally or remotely. It
  compares with the remote-tracking branch and says whether the remote has
  moved since. Remote ref queries remain enabled. The Git subprocesses
  that read the baseline commit, pin and file contents disable lazy fetch.
  A missing pin object leaves the version unconfirmed. A missing object
  needed for the file comparison stops the preview.
