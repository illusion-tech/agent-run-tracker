# Run details and work items

[Command reference](../cli-design.md)

Filter one task’s Runs and interpret its work item reference.

## Run details within a work item

Run rows include a `timing` object. Look at each clock separately.

- `registered_at_ms`, `closed_at_ms` and `registration_elapsed_ms` describe
  the administrative interval. Original lifecycle fields stay available.
- `observed_requests` counts distinct direct requests in the usage
  projection. `timed_requests` counts those with usable source timestamps.
  This includes individual Claude Code transcript requests marked
  `run_self`. A Codex Desktop metadata revision updates one request.
  The Codex process meter counts named native requests after reconciliation
  on both incremental import and rebuild. Without a source timestamp a
  request contributes only to `observed_requests`.
  Summaries, cumulative snapshots, turn totals and descendant records do
  not add observations. `first_observed_at_ms` and `last_observed_at_ms` bound
  available source evidence. `observation_span_ms` needs at least two timed
  requests on one source clock. A single early event has no diagnostic.
  Check `all_observed_requests_before_registration` and `base_matches_output`
  against the original receipts. Neither code reassigns work.
- `work_started_at_ms` and `work_ended_at_ms` are independent attestations.
  Only a pair supplies `work_elapsed_ms`. For a retrospective registration
  `wall_time_ms` stays unknown so administrative time cannot become work.
- Consult `metric_coverage.tool_active_time_ms` for the union of proved
  tool intervals within each Run. Check `state` before using a value.
  For delivery, consult the cohort's `delivery_ms` with its acceptance
  evidence and declared clock. Waiting and parallel work preclude inferring
  active effort from a span.
- `timing.registration` records the original disposition, predecessor
  and evidence anchors or the retrospective source interval. The
  [member history](members.md#member-attribution-and-corrections) retains later
  phase changes. A reviewer's repair stays in the same Run when the
  executor continues. Attribute only the proved repair members.

`report runs` returns every selected Run of a work item with its evidence. For
one known Run, use its full ID. To investigate, select the same failures as the
task report or the same coverage gaps as Doctor.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report runs "$task" --run "$run"
art --repo "$repo" --data-repo "$data" report runs "$task" --failed-or-cancelled
art --repo "$repo" --data-repo "$data" report runs "$task" --incomplete --compact
art --json --repo "$repo" --data-repo "$data" report runs "$task" --unmeasured
```

| Selector | Runs |
| --- | --- |
| `--run <RUN_ID>` | The Run with this complete canonical ID within the work item |
| `--failed-or-cancelled` | Failed, cancelled and aborted Runs |
| `--incomplete` | Runs whose effective coverage is not complete, including unknown coverage and gaps without a reason |
| `--unmeasured` | Runs whose usage nothing states, which add `unmeasured_run` to the totals of the work item. This includes Runs that declared `complete`, which `--incomplete` leaves out. |

Give at least one selector, and each option at most once, even across
subcommand boundaries. Several selectors select the intersection. For a single
exact status, use `run list --task "$task" --status failed`.

All formats return every match in Run ID order. JSON has four top-level fields:
`task_id`, `total_runs`, the number of its Runs before filtering,
`matched_runs`, the length of `runs`, and `runs`. An absent ID and the ID of a
Run outside this work item give the same empty result with exit code `0`, and
neither triggers a broader query. An invalid selector or format exits with code
`2`; configuration, cache and load errors exit with code `1`. Errors leave
stdout empty, and their text on stderr is redacted.

Each row has a `measurement` with the
[states of the readiness report](end.md#check-before-the-end). An ancestor counts
only if it links the queried work item. A row
keeps the nine fields of `runs[]` in the task report and adds the
harness, start and end times and
[per-Run evidence](../architecture/reports.md#run-detail-queries). Shared Runs count whole
and list their original work items.

- Within `direct` and the optional `tree_records`, `tokens.exact` holds proven
  values and `tokens.observed` lower bounds. The latter is absent if identical.
  Pretty marks a lower bound with `≥` and Compact with an `observed_` prefix.
  Missing values stay unknown.
- Model groups distinguish requests from turn records, snapshots and summaries.
  A model name on a snapshot alone cannot establish the token use of that model.
- `tree_records` includes individual subagent requests and summaries that may
  overlap descendants.

For totals of the work item, all warnings or a single complete snapshot, use
`report task` with `--json` from the start.

## Work items

A work item is a GitHub issue, or a pull request without one. Its ID, which the
CLI calls a Task ID, is `gh:<owner>/<repo>#<number>`: an owner and repository
name as GitHub spells them and a positive number without leading zeros, for
example `gh:illusion-tech/laneflow#1742`.

A Run links each of its work items once, with `run start --task`,
`run link-task`, `run restore --task` or the receipt for `run handoff` or
`run backfill`. An ended Run links at least one.
One Run may link several work items that were worked on together. `report task`
then counts it whole under each of them.

A dataset, the repository key under `data/v1/repos`, records the work items of
one repository, which the data repository declares in `data/v1/datasets.json`:

```json
{
  "schema_version": 1,
  "datasets": {
    "laneflow": { "work_items": "gh:illusion-tech/laneflow" }
  }
}
```

A key is the directory name of the dataset as written, and other fields are
refused. Only a declared dataset takes records. Every write needs the
declaration, with or without a work item, so a data repository holds it before
the first Run starts. Every writer and `art validate` apply the same checks:

| Code | Meaning |
| --- | --- |
| `invalid_work_item` | The work item is not `gh:<owner>/<repo>#<number>`. |
| `work_item_elsewhere` | The work item belongs to another repository than the one declared for the dataset. |
| `dataset_undeclared` | The dataset holds records, or a write targets it, but the declaration names no repository for it. Validation reports it once per dataset. |
| `invalid_datasets` | The declaration cannot be read as above. |
| `run_without_work_item` | An ended Run links no work item. |
| `work_item_after_end` | A work item is linked after the end of the Run. |

The declaration belongs to the maintainers of the data repository. ART writes
records, never the declaration, and `validate --base` reports any change to it
(`datasets_changed`).
