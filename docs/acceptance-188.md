# Execution attribution acceptance

Use this page to find the regression tests for
[issue #188](https://github.com/illusion-tech/agent-run-tracker/issues/188).
For supported inputs see the [adapter guide](adapters.md#hosting-a-native-engine).
For existing data see the [upgrade guide](compatibility.md).

## Reproduce

The tests use synthetic inputs and isolated worktrees. They need no private
logs, accounts or running T3 instance. They check how ART reads evidence.
They cannot establish what a particular host exports.

```sh
cargo test --locked --test cli_workflow -- hosted:: registry:: t3_file_context validate_base:: registration::
cargo test --locked --test request_coverage
```

Use a test filter from the tables to narrow either command. The A and R
cases use `cli_workflow`. The S cases use `request_coverage` unless marked
CLI. Several cases share a fixture.

## Verification record

The [original verification record](https://github.com/illusion-tech/agent-run-tracker/blob/4961e4e07bf38fa4861480d12fb49d615e1b835f8c88f5cf3a17b1bff296e011/docs/acceptance-188.md#verification-record)
preserves the versions, counts and observations at the merge of
[PR #189](https://github.com/illusion-tech/agent-run-tracker/pull/189).
For the evidence and limits of each route, see the original checks for
[launch identity](https://github.com/illusion-tech/agent-run-tracker/blob/4961e4e07bf38fa4861480d12fb49d615e1b835f8c88f5cf3a17b1bff296e011/docs/acceptance-188.md#t3-launch-evidence),
[guarded Codex ranges](https://github.com/illusion-tech/agent-run-tracker/blob/4961e4e07bf38fa4861480d12fb49d615e1b835f8c88f5cf3a17b1bff296e011/docs/acceptance-188.md#guarded-codex-ranges)
and [engine switches](https://github.com/illusion-tech/agent-run-tracker/blob/4961e4e07bf38fa4861480d12fb49d615e1b835f8c88f5cf3a17b1bff296e011/docs/acceptance-188.md#engine-switches-on-one-task).
Use the tables below to test the current checkout.

## Request, attribution and result checks

The CLI tests use temporary files, actual reader and writer processes,
published event shapes and a rebuildable projection. The [entry point](../tests/cli_workflow/hosted.rs)
loads the [evidence tests](../tests/cli_workflow/hosted_evidence.rs) and the
[process meter](../tests/cli_workflow/codex_meter.rs).

| Case | Test filter | Observable result |
| --- | --- | --- |
| A01 | `a01_late_sampling` | One 400-token request. Unreported amounts progress through 400, 400, 0 and 400. |
| A02 | `a02_model_selection` | Provider evidence determines the observed price. Configuration alone leaves the price unknown. |
| A03 | `a03_` | Root session and child threads are checked separately. In the [inherited history fixture](../tests/cli_workflow/hosted_child.rs) one parent and two children contribute five requests, three tools and 370 input plus 122 output tokens in either order. Replays add nothing. Missing compaction responses remain gaps. |
| A04 | `a04_` | One primary in either order. A matched exec and native interval count 400 once. Competing writers cannot both win. |
| A05 | `a05_reject_ambiguous` | Unresolved overlap blocks the second charge. Verified independent launches can contribute separately. |
| A06 | `a06_` | Pending, confirmed, conflicting and command-exit evidence update the same attempt. |
| A07 | `a07_bound_preview`, `concurrent_replays` | A replacement or a competing owner invalidates a write. A compatible tail and an identical replay are safe. |
| A08 | `a08_` | The endpoint includes all previous turns. 400 + 300 followed by 1,000 yields 700 and 300. |
| A09 | `a09_` | A first 700 without proof adds zero to the lower bound, including ordinary CLI imports with a declared runtime. Verified fresh and continuous resume evidence yield 700 and 300 respectively. |
| A10 | `a10_` | Registering a delegate before or after collection preserves the charge and the v1 binding. |
| A11 | `a11_` | The compaction fixture reconciles 28,336, 29,092 and 32,217. Replays and covered compactions do not add 756 twice. |
| A12 | `a12_late_response` | A late terminal moves effort between outcome groups without changing the number of requests or their sum. |
| A13 | `a13_` | Distinct suffix responses at ordinal 3 contribute 800 across two requests, including equal timestamps. A copied response cannot add a charge. |
| A14 | `a14_shared` | Shared, item-specific and group-only assignments conserve the union. |
| A15 | `a15_`, `simultaneous_successors` | Stale edits, concurrent successors and inconsistent offline copies fail. Earlier snapshots retain their original assignments. |
| A16 | `a16_` | Request, tool and Run retries remain distinct. The 600-token intersection belongs to the 800-token union. |
| A17 | `a17_timed_out`, `bounded_output` | A timed-out child still contributes 800 of 1,000. Delivery, adoption and review remain separately evidenced. |
| A18 | `a18_` | Codex contributes 400 and Antigravity 600 under one host. Delegation and publication dependencies are checked. |
| A19 | `a19_stable_native` | Two scoped calls at the same ordinal take 20 ms cumulatively. A copied call at another ordinal adds nothing. |
| A20 | `a20_finalize` | Two attempts remain two when the second result arrives beyond the selected range after a partial end. |
| A21 | `a21_`, `supplements_fill_unknown` | Partial native fields merge to 400 in either order. Conflicts retain the known 300 input. Explicit revisions retire only the named readings. |
| A22 | `a22_` | A closed Run can correct one member without rewriting the original link. Publication previews cover both affected tasks. |
| A23 | `a23_known_codex` | 400 can be attributed to Codex before the agent is known. Binding the agent leaves engine totals unchanged. |
| R01 | `r01_handoff` | Implementation 200, review 600 and repair 400 total 1,200. Only 800 has independent provider model evidence. |
| R02 | `r02_` | The section 7 samples distinguish configuration and request selection. Matched sources contribute 400 once. With an independent 600 the hosted total is 1,000, with exact count 2 only after inventory. |

## Aggregates and conservation

The [reader tests](../tests/request_coverage.rs) pass scoped, synthetic
constraints to [the Rust coverage API](../src/request_coverage/tokens.rs).
The same scalar conflict check is used by the Codex process meter. These
cases assume that the caller has verified population, units, boundaries,
generation, compactions and auxiliary exclusions. The CLI does not accept
an arbitrary host total or infer these guarantees from a T3 notification.

| Case | Test filter | Observable result |
| --- | --- | --- |
| S01 | `s01_s04` | Details of 600, 400 and 200 with main 1,000 and tree 1,200 contribute 1,200. The independent list closes the count. |
| S02 | `s02_s03` | A tree summary alone yields an exact 1,200, zero seen requests and an unknown request count. |
| S03 | `s02_s03` | Missing child usage leaves a lower bound of 1,000 even when both requests are identified. |
| S04 | `s01_s04` | A contradictory 1,100 withdraws the exact total, retains the 1,200 bound and preserves the exact count of 3. |
| S05 | `s02_s03` | Context and auxiliary input outside the population supplies neither requests nor tokens. Only an explicit empty inventory establishes zero. |
| S06 | `s06_s08`, CLI `joint_tool_results` | Reconnection reuses the member, a retry counts separately and tool results cannot create tokens. |
| S07 | `s02_s03`, CLI `a09_`, `a11_` | Mixed scope, missing origin, counter rollback and unproven compaction leave the unverified amount open. |
| S08 | `s06_s08`, CLI `s08_zero_work` | Child 200 leaves 1,000 unassigned out of 1,200. Adding a zero-token request closes a two-member list. A third member reopens it until the active lists agree. |

A matching list cannot hide a contradictory list. The CLI cases cover
both arrival orders, a missing predecessor, self-replacement, replay
and a cold rebuild. `an_independent_inventory` compares task, runs,
breakdown, doctor and comparison views. `an_earlier_cutoff` checks the
earlier snapshot independently.

## Shared contracts with related issues

| Contract | What to verify | CLI test filters |
| --- | --- | --- |
| [Tool results](https://github.com/illusion-tech/agent-run-tracker/issues/185) | An unfinished call blocks complete closure. Late results stay with the initiating Run. | `pending_or_ambiguous_native`, `handoff_does_not_move`, `joint_tool_results` |
| [Metric coverage](https://github.com/illusion-tech/agent-run-tracker/issues/186) | Settling tools keeps 1,000 observed tokens and two observed requests. It cannot establish the exact request count. | `joint_tool_results` |
| [Work across executors](https://github.com/illusion-tech/agent-run-tracker/issues/187) | A return to the first engine preserves three Runs and two directed handoffs. For pointer changes see the [Run lifecycle](cli-design.md#hand-off-a-worktree). | `joint_return_to_the_first_engine`, `handoff_keeps_unfinished`, `competing_handoffs` |
| Independent review | Preserve repair participation after a label withdrawal, later delegation or reassignment. Check verdict time against the first repair. | `a_verdict_reached_before`, `withdrawing_a_repair_label`, `a_repair_link_precludes`, `a_later_delegation_proves`, `a_delegated_planner_still` |
| Comparison boundaries | Apply inclusive entry and exclusive cutoff. Keep detached evidence visible. | `native_tool_times_bound`, `moving_the_last_output_member` |

## Reconciliation across imports

- `every_codex_snapshot` and `one_codex_target` change the response
  identity, amount or field presence at a shared position. Check both
  incremental orders, unchanged ledgers on refusal and idempotent replay.
  `offline_prefix_conflicts` and `an_offline_merge_cannot_reuse` rebuild
  independent copies and check rollback in both database insertion orders.
- `later_unselected_planner`, `explicit_steps_also`, `a_later_user_boundary`
  and `one_user_interval` check sparse responses, tools and user inputs
  within and across Runs. `filling_a_same_session_gap` checks that the
  fourth launch stays with the second measured Run after backfill.
- `historical_cli_without` withholds a possible second copy of 400
  tokens even in the link union. `link_amounts_follow` checks a 500 to
  400 correction and conflicting receipts on active links.
  `a22_closed_run` checks the same 400 unassigned tokens after withdrawal
  on the original and subsequently corrected task. The corrected task
  has 200 tokens per acceptance as a lower bound until reassignment,
  then exactly 200.

## Upgrade and privacy

The [original mixed-data check](https://github.com/illusion-tech/agent-run-tracker/blob/4961e4e07bf38fa4861480d12fb49d615e1b835f8c88f5cf3a17b1bff296e011/docs/acceptance-188.md#upgrade-and-privacy) used
ART 0.11.0 as its baseline. Repeat the following checks with synthetic
data in an isolated repository when changing the reader.

1. Check all three T3 runtimes with `ingest capabilities`. Verify the
   timeline version, guarded launch support and lack of automatic location.
2. Rebuild the unchanged baseline. Compare raw readings and v1 links
   independently of current report totals. The direct Codex Desktop fixture
   with 37 responses keeps 14,800 tokens. Its exact request count needs
   independent evidence. See [historical reports](compatibility.md#what-changes-in-historical-reports).
3. Append one hosted request with 200 input and 50 output tokens on a
   second task. Check idempotent replay, `validate`, `validate --base`
   and a clean rebuild from public files alone. Expect 250 tokens and one
   observed request. A whitespace rewrite of a published JSONL line must
   fail baseline validation even if structural validation passes.
4. Preview publication against a temporary bare remote. Its ref must
   remain unchanged. Check public files and diagnostics for private
   markers, selection tokens and input filenames.
