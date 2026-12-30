# Members and work results

[Command reference](../cli-design.md)

Assign work, correct an attribution and link outcomes to a fixed membership.

## Member attribution and corrections

`report task X --members` expands the effective assignments in
`member_work.members`. Use `--json` to get the immutable `record_id`, storing
Run and current `tasks`, `agent` and `phase` objects. The linked Run totals
above this view always describe the original item X. Add one or more
`--include-task Y` options to take a union **only in the member view**.
All items must name the same repository.

- `assigned` counts selected requests and tool attempts once, with the
  attributable Token subtotal and its cost evidence. `shared` is a subset.
  `pooled` describes groups with unresolved recipients. A pool contributes
  to the union only if it contains every candidate. `unassigned` records
  withdrawals without a successor. Never add these columns.
- `observed_request_count` counts identified requests. An exact count needs
  a matching independent inventory for the same population. A narrower
  slice cannot inherit a Run's proof. `total_tokens` stays null when an
  unresolved allocation or an out-of-scope measurement prevents a total.
  A known subtotal can still be zero. A Run without a reading can leave
  `assigned.tokens` and its price known while `total_tokens` is null.
  An agreed empty inventory can prove that no requests need assigning.
  Summaries, tree coverage and process counters have no selectable
  request identities.
- `report runs X --run P` and `report breakdown X --by agent` show the
  storing Run and the effective executor. An agent is scoped to its Run.
  The executor's declared role and the observed phase are separate.
  `report doctor` lists membership gaps. In a frozen comparison, inspect
  each group's `member_work` and the union in `all.member_work`. Work
  spanning the group boundary is shown in `boundary`. It cannot increase
  both groups' comparison subtotals.

**Correct one request after the Run ends.** In this PowerShell 7 example,
`$art` names the executable and `$common` contains `--repo demo --data-repo`
and the directory argument. Use the original `$run`, UTC `$month`, linked
`$item`, an independently verified `$verifiedKey` and a fresh reference
`$independentReference` to the evidence. Choose a new private file `$proof`
outside the data repository. The preview writes no Run records.

```powershell
$report = & $art --json @common report task $item --members | ConvertFrom-Json -Depth 40
$row = @($report.member_work.members | Where-Object {
    $_.storing_run -eq $run -and $_.record_id -eq $verifiedKey
})
if ($row.Count -ne 1) { throw 'Check the Run and member key' }
$change = @{
    schema_version = 1
    run_id = $run
    observation = @{
        source = 'member_change'
        dataset = 'demo'
        reason = 'correct'
        evidence_id = $independentReference
        edits = @(@{
            record_id = $verifiedKey
            before = $row[0].tasks
            after = @{ axis = 'tasks'
                       tasks = @('gh:example/demo#2')
                       shared = $false }
        })
    }
}
$change | ConvertTo-Json -Depth 30 | Set-Content -LiteralPath $proof -Encoding utf8NoBOM
& $art --json @common ingest evidence --run $run --year-month $month --evidence-file $proof
```

Check `projected_run.before` and `after` for each affected item, including
agents, phases and estimated costs. Check the unchanged Run links, the
whole file and the dependencies in `publication`. Only after review repeat
the last command with `--expect-selection` and the returned selection.
Keep the same private input. After a competing change, inspect the current
assignment and re-evaluate the evidence. Never refresh a digest blindly.

**Allowed changes.** Supply a sorted, unique task list. One task is
exclusive. Two or more with `shared: true` are explicitly shared. With
`shared: false` they form a pool. Use `bind` for an initial fixed scope
within existing links, `correct` for an independently verified replacement
(including an item in the same dataset never linked to the ended Run), and
`withdraw` with an empty task list or null agent or phase to remove an
assignment. Copy the complete corresponding cursor into `before`. Each
entry in `edits` covers exactly one record and axis. A phase uses
`{"axis":"phase","phase":"review"}` with `research`, `implementation`,
`review`, `repair`, `verification` or `triage`. The phase leaves the
Run's initial role intact. A tool attempt has its own key. Selecting
a request never selects all its tools.

**Resolve a delegate.** Register the child with the verified parent
(`run start --parent P`), entry surface and root runtime. Use the original
Run P for corrections. Set `after` to `{"axis":"agent","agent":"C:root"}`
with the full child Run ID in place of C. For the [host launch example](launches.md#import-a-verified-launch),
include the following object as `observation.delegation`. Replace all
example identifiers with observed values.

```json
{
  "target_run": "run_01k6z8f7q2w9x4m3n5p6q7r8sa",
  "parent_thread_id": "host-A",
  "child_thread_id": "host-B",
  "delegation_id": "delegation-A",
  "first": 3,
  "last": 3
}
```

Use inclusive native positions. A first-level native Codex delegation
requires `native_codex: true` and the native parent and child thread IDs.
A handoff, common session, matching amount or model cannot prove a
delegation. For an independently verified local root, use the storing
Run ID followed by `:root`. This cannot convert a hosted delegate into
the root. ART checks the consistency of the evidence. The operator
remains responsible for the source of each assertion.

## Work results and handoffs

Use `art --json report task TASK_ID --members` with the selected dataset
to find the storing Run and original record keys. Take the result from
an independent observation with an occurrence time. For example, an
authorized delivery receipt may establish that only part of a patch
arrived. Prepare this private export with the actual values and use the
[two evidence commands](evidence.md#independent-request-evidence) to preview, review
and append it to the storing Run.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8sa",
  "observation": {
    "source": "work_result",
    "dataset": "demo",
    "task_id": "gh:example/demo#1",
    "evidence_id": "receipt-7",
    "output_id": "patch-A",
    "occurred_at_ms": 1796352970000,
    "records": ["<original record_id>"],
    "claim": {"kind":"delivery","status":"partial"}
  }
}
```

Supply a sorted, unique, nonempty list of records individually assigned
to the item. Use a unique evidence ID per observation. Keep the same
item, output ID, storing Run and records for every claim about that output.
For a new revision with a different set of members choose a new output ID.
ART publishes opaque references in place of the private output and receipt
IDs. Do not include comments, patch content, account names or raw responses.

| Claim kind | Other fields in `claim` |
| --- | --- |
| `delivery` | `status` is `delivered`, `partial` or `not_delivered`. |
| `adoption` | `status` is `adopted`, `partial` or `not_adopted`. |
| `acceptance` | `verdict` is `pass` or `changes`. Supply `reviewer` and, only with supporting evidence, the boolean `independent`. |
| `handoff` | `next` identifies work by the receiving Run on the same item. |

Both `reviewer` and `next` use an object with `run_id` and `record_id`.
Review `projected_run.before`, `projected_run.after` and
`projected_run.publication.requires_run` for the effect on outputs
and the Run needed for publication. Confirm only the exact selection.
A handoff records a transition between Runs. The active Run stays unchanged.
Replaying an identical receipt adds no work. A later correction can
detach the receipt from the current view. Check `analysis.gaps` and the
detailed evidence for both occurrence and registration times.

Read `member_work.analysis.outputs` for the contributing agents, reviewers,
self-checks and separate results. A tool success, delivery or merge alone
cannot prove adoption or independent approval. Positive independence
evidence requires a distinct reviewer working in review or verification.
A contributor to the output cannot provide that independent check. Nor
can a reviewer who had begun a repair on the same item when the verdict
was reached. That verdict counts as a self-check. A valid request-level
repair link identifies the participant even on a shared Run. Changing
or withdrawing a label preserves a verified native child, T3 delegate
or T3 root identity for this check. Unknown reviewer or
contributor labels cannot establish independence. A verdict reached
before the reviewer's first repair record stays independent. Set
`occurred_at_ms` to the time the verdict was reached, read on the clock
of the native records. Do not use the time you register it. ART never
places a verdict before the cited review record. When one of the
reviewer's repair records states no native time, an otherwise earlier
verdict supports neither result. Opposing claims remain `conflicting`.
Missing evidence stays `unknown`. See
[work analysis](../architecture/members.md#work-analysis) for the ordering rule,
retry overlaps, cost scenarios and denominators.

**A separate model receipt.** To establish a Gemini model on one
Antigravity request, replace the whole `observation` above with a
[verified response binding](../sources/antigravity_transcript.md#provider-model-evidence)
from an authorized source. The join must exist independently of the
transcript. Omit the observation if the join is unavailable.

```json
{
  "source": "gemini_generate_content",
  "binding": {
    "instance_id": "instance-A", "session_id": "session-A",
    "step_index": 3, "response_id": "response-A"
  },
  "response": {"responseId":"response-A","modelVersion":"gemini-4-neon"}
}
```
