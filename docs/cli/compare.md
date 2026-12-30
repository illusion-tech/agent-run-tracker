# Repair links and comparisons

[Command reference](../cli-design.md)

Verify the evidence for a repair or retry before comparing work items.

## Repair and retry evidence

Links record that a Run, or some of its requests, repaired a reviewed change or
retried an earlier Run. Ordinary Runs need none.

A verified review, a retry and an acceptance decision are separate claims.
Record them only with permission, and do not infer them from a role, a failed
Run, commit mappings, a merge, nearby timestamps or a shared work item. ART
verifies local identities, scope and consistency offline. Whoever supplies a
source ID must independently verify what that source says.

```sh
art --repo "$repo" --data-repo "$data" report links "$task"
art --repo "$repo" --data-repo "$data" --json --minify report links "$task" --run "$run"
art --repo "$repo" --data-repo "$data" --json sync links --file batch.json --dry-run
art --repo "$repo" --data-repo "$data" sync links --file batch.json --expect "$preview"
art --repo "$repo" --data-repo "$data" report breakdown "$task" --compact
```

A dry run writes no data or cache and reports a `preview` digest. Pass its exact
value to `--expect`; if the result has changed since, the write fails with
`preview_changed`. A direct write without `--expect` is also possible. The batch
is a regular local JSON file of up to 8 MiB. Keep it outside the data
repository.

This synthetic batch links an entire repair Run to the first verified revision
round on PR 7. Replace the identities with locally verified ones. The data
repository must already declare the dataset, contain the ended Run with this
work item, and hold a PR record that links it to the same work item.

```json
{
  "schema_version": 1,
  "repo": "demo",
  "task_id": "gh:example/widget#42",
  "links": [{
    "id": "101",
    "kind": "repair",
    "run": "run_01m9t077rddcfmcdtb0r000003",
    "source": {"kind":"github_review","pr":7,"round":1,"id":"7001"},
    "scope": {"kind":"run"}
  }],
  "decisions": [{
    "link_id": "101",
    "source": {"kind":"check_run","id":"8012"},
    "result": "accepted"
  }]
}
```

**IDs.** Link and evidence IDs are positive decimal strings of at most 19
digits without leading zeros. Assign a stable link ID within the work item.
Source IDs refer to records that can be checked independently within their
source and project. A batch holds no URLs, free text, paths, raw messages or
usage that you wrote yourself.

**Sources.**

| Link | `source` | Rules |
| --- | --- | --- |
| `repair` after a PR review | `{"kind":"github_review","pr":7,"round":1,"id":"7001"}` | Needs a positive PR number and a verified positive round. |
| `repair` after an independent review without a PR | `{"kind":"independent_review","run":"<review-run>","id":"7002"}` | Needs a different, ended review Run on the work item. Adds no PR round. |
| `retry` | `{"kind":"local_record","id":"1002"}` | Requires `previous_run` on the same work item. Needs no PR. The predecessor may be one of several attempts, and keeps its own status and cost. Self references and cycles, also across batches, fail. |

- Across all work items of the dataset, active links with the same review ID
  must name the same PR and round (`review_conflict`). Revoke an incorrect
  binding before or alongside its correction. If a Git merge brings conflicting
  claims together, batches of revocations alone can retire them one work item at
  a time. Validation and rebuild fail until all conflicts are cleared.
- An unknown rework total of a PR stays unknown, even with one verified link. A
  known total must cover the round. First correct historical default zeros from
  evidence.
- `decisions` can follow later. Each binds one link to a `check_run` or
  `local_record` and an `accepted` or `rejected` result. Conflicting results for
  the same source and link fail. Different sources can disagree, which is
  reported as `conflict`. No decision means `unknown`. A decision changes
  neither measured effort nor the acceptance status of the work item.

**Scope.**

| `scope` | Use |
| --- | --- |
| `{"kind":"run"}` | The whole Run belongs to the claim. |
| `{"kind":"requests","refs":["q_…"]}` | A part of a mixed Run: only requests that you verified independently. |
| `{"kind":"unmeasured"}` | The intent is known, but the boundary is not. |

Leave the link out entirely when the intent is uncertain.

To select requests, query `report links` with the full `--run` ID and copy
complete `reference` values. Only that view returns the candidate records and
expands selected references; its subtotal still covers the entire work item. A
null reference with a reason marks an ineligible record. ART requires an
individually named direct delta request with an exact token total. Turn records,
cumulative snapshots, summaries and tree records cannot be split, even when an
adjacent difference is known.

**Reading the result.** A breakdown omits `linked` when the work item has no
link record. Otherwise it holds `repair`, `retry`, `both` (the intersection) and
`union` (deduplicated), since one request can belong to both.

- `tokens` or `wall_ms` is exact for the named scope only. When only a lower
  bound is proven, `observed_tokens` or `observed_wall_ms` holds it instead.
  Missing evidence stays null.
- A proven empty intersection has zero tokens; an absent category has unknown
  tokens.
- Check `reasons`, `unmeasured_links` and `stale`. Shared Runs and tree
  summaries cannot be charged as exclusive direct work.
- A complete selection of known requests does not establish that a transcript
  is exhaustive. Selecting 200 + 150 tokens as repair and 150 + 250 as retry
  proves 600 unique tokens. If the transcript can omit calls, selecting that
  whole Run proves only a floor of 600.
- Cumulative time counts once per distinct whole Run with consistent times.
  Request latency, token proportions and gaps never allocate Run duration.
- `union_ms` is the time covered by trusted intervals. For several Runs, both
  `report links` and `report breakdown` need `--same-clock`. Two nested Runs of
  80 and 60 seconds can accumulate 140 seconds while covering 80.
- None of these subtotals increases the total of the work item. `report compare`
  does not sum linked amounts across work items. Its `task_links_not_aggregated`
  includes revoked history; use `report links` to see which links are active.

**Correction.** A batch appends normalized claims to
`tasks/<thousand-bucket>/links-<number>.json`. Repeating identical facts changes
nothing. Mismatched IDs, source conflicts or missing references reject the
whole batch. ART replaces no claim silently and publishes nothing by itself.

- ART binds the selected evidence when it writes. Unrelated requests do not
  change a partial binding. A missing or changed selected record makes a claim
  stale: reports withhold its amount, and validation, `sync rebuild` and
  publication reject it until it is resolved.
- To retire a claim, submit `revocations` with a `link_id` and its exact
  `binding` from the JSON of `report links`, under the same dataset and work
  item headers. Give the correction a new ID. The old record and its decisions
  stay auditable.
- Do not include ART-generated bindings in new links.

**Sharing.** Upgrade readers, validators and publishers before you share the
first link file, because older versions can reject or skip it. No backfill is
required. Review `publish --task … --dry-run` for the `links` file and every
affected Run; `publish --run` selects no links. Permission to save locally does
not include permission to publish.

For reproducible synthetic cases, run
`cargo test --test cli_workflow reports::links` and
`cargo test --test publish task_links` in the source tree.

## Comparing work items

Use `report compare` when a project has a frozen cohort and independent
acceptance evidence. The [example manifest](../../examples/cohort.json) pairs with
the public sample. Its single synthetic item is an accepted delivery with
incomplete token coverage. Run these commands from the repository root:

```sh
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json --compact
art --json --minify --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
```

The query takes one local UTF-8 JSON file of up to 8 MiB. It reads the same
records and loads the same disposable cache as `report task`, so review the
cache path first, including any configured default. It never writes to the data
repository, imports the manifest, resolves its references or contacts GitHub,
and it needs no integration with an acceptance system.

Freeze all source files at the declared cutoff, including PR records and
counter context. ART checks the available timestamps, including both
ends of native tool results. A start before entry can put the Run
outside the cohort. A start or end at or after the exclusive cutoff
invalidates the snapshot. ART relies on you for the
identity of the snapshot, undated facts, completeness and the independence of
the review. A label cannot prove that a changing checkout matches a historical
snapshot.

**Manifest v1.** Use the example as a template. Start with the complete planned
intake, including work items that have no Run, commit, PR or successful
attempt. Choose one task family and difficulty before you inspect results. The
project supplies the labels and the evidence from an external evaluation.

Identifiers are opaque: 1 to 96 ASCII letters, digits, dots, underscores or
hyphens, without `..`. Harness and model IDs can have components separated by
slashes, up to 160 bytes in total. Keep private review text and personal data
out of the file and the identifiers. All times are nonnegative Unix
milliseconds.

| Field | Meaning |
| --- | --- |
| `schema_version` | Integer 1. Unknown or duplicate fields are errors. |
| `scope` | `dataset`, which matches the selected repository key, `study`, `snapshot`, `task_family`, `difficulty` and an optional common delivery `clock`. The intake window is `[start_ms, end_exclusive_ms)`. The observation period ends just before `cutoff_ms`, which is at or after the end of the intake window. |
| `groups[]` | A unique plan `id` (`all` is reserved), `acceptance_rule`, `token_basis` and a nonempty `strategy` of role assignments. A group can name a `permissions` label. Each assignment names a `role` and optionally `harness`, `runtime_id`, `model`, `model_layer` and `effort`. Keep tokenizer, caching and counting conventions fixed within one token basis. |
| `members[]` | A unique canonical work item `task_id` in the GitHub repository that the dataset declares, its `group`, `entry_ms` inside the intake window and an optional verified `start_ms`. The start lies between the entry and the first known decision. |
| `members[].outcome` | `accepted` or `abandoned` requires `decision_ref` and `outcome_ms`. `open` requires a `decision_ref` that confirms work still in progress at the cutoff, and takes no `outcome_ms`. Otherwise use `unknown` with neither. |
| `members[].first` | The first independent decision under the rule of the group. `pass` and `changes` need `first_ref` and `first_at_ms`. A verified `not_submitted` requires only `first_ref`. Use `unknown` with neither when evidence is missing. |

Use null or leave out a missing optional field. Decision times lie between the
entry (inclusive) and the cutoff (exclusive), in chronological order. An
accepted member cannot be `not_submitted`. An open or abandoned member cannot
have a passing first decision under this contract. A Run status, merge, closure
of the work item or PR round count alone is no independent verdict.

**Plan and observation.** Each row describes the plan assigned in advance.

- In JSON, `observed` pairs Run roles and harnesses with direct model, effort
  and measurement evidence. A Run with only tree records keeps its role and
  harness with null measurement fields.
- `tree_observed`, when present, lists the models, efforts and kinds recorded
  within a tree. Even an individual tree request leaves the executing role and
  harness unknown.
- Only conflicts in `observed` trigger `plan_deviation`. Missing metadata cannot
  confirm compliance. A model named on a cumulative reading cannot claim all the
  work.

**Member comparison.** Freeze permissions, the acceptance rule, the
intake, the data and the cutoff together. The optional group label
`permissions` records the study design. It cannot attest to observed
privileges. A strategy entry can specify a registered `runtime_id` and,
with a model, a `model_layer` of `configured`, `requested` or
`provider_reported` (the member comparison default).

Inspect `member_work.plan_assessment.dimensions` for request counts,
token amounts and coverage. Read `role` from the member phase, `harness`
from verified launches, and `runtime` from execution evidence. Inspect
`effort` and all three model layers separately. `selected_layer` checks
the declared model layer. Only a complete assignment can match
`strategy`. A request that matches the engine of one assignment and the
model of another may deviate from both. Coverage divides known matches
and deviations by assessed requests. Unknowns and conflicts have their
own groups. Unspecified criteria add no observations. If there is no
planned assignment for the observed phase, record the role deviation
and check the other axes against all planned alternatives.

When `member_scope` appears, all groups use the same member policy for
the per-acceptance numerator, pricing and model outcome sample. A failed
request moved from one group to another moves its sample with its cost.
A shared request enters the union once. An item without Run evidence
prevents an exact rate. If a Run lacks both a usage reading and a
covering tree, the assigned subtotal can remain exact while the group
and union show lower bounds for tokens and USD per acceptance. Use
`member_work.total_tokens` and each rate's `lower_bound` flag to tell
them apart. Mixed token bases suppress aggregate token amounts without
discarding independently priced USD evidence.
Review `member_work.boundary`,
unassigned work and `analysis.mixed_runtime` separately. The original
`included` and label comparisons remain available. Evidence appended
later can change current output states. It cannot change the manifest's
frozen `outcome` or `first` decision.

**Population.** `included` counts the union of Runs and applies the same counter
projection and tree coverage as `report task`. It includes failures,
cancellations, retries, work on abandoned items, work after acceptance and
before the cutoff, unfinished work and uncommitted reviews.

- A Run shared inside a group counts once.
- A Run with tree records and its descendants stay together for group
  assignment, even when their request deltas add.
- A Run or tree that spans groups enters `cross_group`, and the whole cohort
  once. It contributes to no exact group total.
- A component that touches another queue or predates the entry appears only as
  `outside` exposure.
- ART never prorates a Run.
- An empty child under a subtree summary does not by itself weaken that reading.
  Explicit usage gaps, overlapping descendant measurements and Runs without any
  covering evidence can still prevent an exact total.

**Tokens and cost per acceptance.** `per_accepted` keeps numerator and
denominator for the chosen population. It divides the member token amount
(or the whole included amount for a legacy study) by confirmed acceptances. With zero acceptances or unknown outcomes it is null. An
incomplete numerator can prove a lower bound for a known positive denominator.
`observed_tokens`, `lower_bound` and `≥` mark bounds. Without evidence the
amount is null.

- `per_accepted_cost` reports USD per acceptance when the included slice has a
  single `cost_basis`. With `cost_basis = "mixed"`, `cost_by_basis` holds
  separate totals, and the top-level `estimated_cost_usd` and
  `observed_estimated_cost_usd` stay `null`.
- Warnings name what prevents a comparison: `cost_basis_mismatch` for mixed
  bases, `pricelist_version_mismatch` when pricelist versions differ, and
  `pricelist_entry_mismatch` with `pricelist_mismatches` when the same canonical
  model uses different `(effective_date, tier)` entries.
- Cost is independent of `token_basis_mismatch`: with mixed token bases, ART
  still aggregates the USD evidence of `all.included`, `per_accepted_cost`,
  `cross_group` and `outside`. Compact shows
  `total_usd=<...> observed_usd=<...>`.
- `unavailable` lists `["repair_time", "retry_time", "human_intervention"]`.

An open cohort describes progress at the cutoff. Do not compare final
efficiency while outcomes can still change.

**First decisions and rounds.** The independent first-pass fraction is
`first_passed / first_known`. A failed first decision followed by abandonment
stays in the denominator. Check `not_submitted` and `first_unknown` separately.
PR rounds count each repository and PR number once, with distinct counts for
unknown rounds, zero rounds and no PRs.

**Slices.** The failed or cancelled, abandoned-only and no-commit review slices
use direct records of included Runs and may overlap. Abandoned-only requires
that every linked item is abandoned. A slice without Runs has no measured
amount. Without explicit links, even Run details cannot establish retry or
repair costs.

**Delivery.** Delivery measures accepted work from the verified start to
acceptance, and needs `scope.clock`. `delivery_ms` holds the measured subset in
ascending order. P50 and P90 use the observation at one-based rank
`ceil(n × p)` and require that all accepted items are timed and every outcome is
known. Run wall time and the span of a work item measure different intervals.
Report throughput, fees and human intervention separately when external
evidence supports them.

**Comparability.** Compare only like populations. Different token bases suppress
combined token amounts. Different acceptance rules suppress combined rates and
delivery distributions. Counts remain descriptive. `different_follow_up` marks
unequal empirical distributions of the time from entry to cutoff. Check
warnings, observation length, coverage and sample size before you draw
conclusions. The report assigns no score or causal effect.

**Results.** A valid empty or incomplete cohort exits with code `0`. Invalid
arguments (`invalid_arguments`), a missing dataset declaration
(`undeclared_dataset`) and invalid manifest content (`invalid_cohort`) exit with
code `2` before the cache is opened. Read, source snapshot, projection and cache
failures exit with code `1`. Errors on stderr are redacted. The text formats
keep all plans and show gaps. To inspect a link, use the original manifest and
`report breakdown` or `report runs` of the work item against the same frozen
source.

**Offline check.** Run `cargo test --test cli_workflow reports::compare` in the
source tree. The synthetic fixture has three plans with 12 items, 9 of them
accepted, 22 distinct Runs and 54,900 tokens, 18,300 of them on unsuccessful
attempts:

| Plan | Median delivery | Tokens per acceptance | Observed rework rounds |
| --- | --- | --- | --- |
| A | 360 min | 6,000 | 1 |
| B | 240 min | 7,200 | 1 |
| C | 420 min | 5,100 | 2 |

Adding 3,600 cancelled tokens raises A to 7,200. A separate shared review of
900 tokens raises the overall numerator once and leaves A and B with lower
bounds. The differences illustrate tradeoffs and say nothing about the
performance of any actual model.
