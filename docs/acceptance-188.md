# Execution attribution acceptance

This is the local verification map for [issue 188](https://github.com/illusion-tech/agent-run-tracker/issues/188).
The automated cases use synthetic, explicitly supplied records. No live T3
database, user conversation, account, provider receipt or public data
repository is required. Private launch and revision evidence is a reader
contract. The tests cannot establish that a particular host exports it.

## Reproduce

Use the checked-out workspace with its lockfile. On Windows the acceptance
run used Rust and Cargo 1.100.0, Git 2.56.1.windows.2, the registry from
the checkout and the crates.io ART 0.11.0 executable for the legacy check.
Use separate temporary work and data roots. The development binary still
carries the 0.11.0 package version. Check capabilities before using it.

```sh
cargo test --locked --test cli_workflow -- hosted:: registry:: t3_file_context validate_base::
cargo test --locked --test request_coverage
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --no-fail-fast -- --test-threads=8
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps
bash .github/scripts/release_test.sh
bash -c 'source .github/scripts/release.sh && VERSION=Unreleased release_notes < CHANGELOG.md'
cargo test --locked --release --jobs 4 --test context --test counter_projection -- --ignored --test-threads=1
```

The case IDs below follow section 5 of the issue in order. The table gives
test name fragments for `cargo test --locked --test cli_workflow -- <fragment>`.
Use `--test request_coverage` for the S-series aggregate checks. Several
assertions share a fixture. The 33 rows count scenarios, not test functions.

## Verification record

The 2026-12-27 Windows workspace run passed 1,154 tests with no failures,
including 526 CLI workflow tests. Both opt-in timing comparisons passed
separately in release mode. The 89 hosted CLI tests are part of the
workspace total. Formatting, Clippy and Rustdoc with warnings denied,
the release note tests and generation of the Unreleased section passed.
No release or publication of telemetry was part of this check.

### Evidence rejections

`launch_errors_match_in_preview_and_write` exercises 14 invalid launch
observations. Both paths identify the same failed check, redact private
values and preserve the original Run. `evidence_messages_localize` checks
a malformed supplement in English and Simplified Chinese. The remaining
hosted rejection cases check the specific code or existing diagnostic,
including claims held by another Run, stale corrections and retry cycles.
See [evidence rejection codes](cli-design.md#evidence-rejection-codes).

### Host and reader limits

- **Launch evidence.** The [T3 0.1.18 thread API](https://github.com/pingdotgg/t3code/blob/v0.1.18/packages/contracts/src/orchestratorMcp.ts#L588-L632)
  describes Runs and timeline items. The [Codex adapter](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts#L6272-L6286)
  accumulates usage by thread and turn. Neither establishes the required
  per-response launch mapping. An authorized, read-only Codex 0.180.0
  preview confirmed that the native reader can see requests. It produced
  no bound selection. Only synthetic launch evidence exercised the guarded
  writer. Other export mechanisms remain unverified.
- **Tool ranges.** `codex_ranges_with_pending_or_completed_tools` rejects
  both pending and completed calls with `unsupported_hosted_tools`.
  A matched output without a structured status leaves a call pending
  in a growing log. A separate synthetic 0.180.0 check reproduced this
  with both function and custom tool outputs. Adding explicit success
  moved the call from pending to completed and the range still failed.
  The Run file remained unchanged.
- **Claude Code.** The [T3 Claude adapter](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.ts#L16648-L16667)
  handles model usage. ART's `runtime_discovery_and_host_capabilities`
  checks that `anthropic/claude-code` is unregistered as a runtime here.
  A host-only Run can start and end with a gap. Direct transcript import
  into that Run returned `unverified_host_selection` before reading a file.
- **Codex process metering.** `a23_known_codex_work` keeps all 400 tokens
  unassigned by model even after attaching a verified rollout and binding
  the root agent. Both estimates are null. A model receipt is rejected
  with `conflicting_codex_meter`. This scope is specific to the optional
  0.179.0 process meter. The [Codex 0.180.0 protocol](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/protocol/src/protocol.rs#L2497-L2507)
  also describes the native label as the sampling choice.

## Request, attribution and result checks

The CLI tests use temporary files, actual reader and writer processes,
published event shapes and a rebuildable projection. The [entry point](../tests/cli_workflow/hosted.rs)
loads the [evidence tests](../tests/cli_workflow/hosted_evidence.rs) and the
[process meter](../tests/cli_workflow/codex_meter.rs).

| Case | Test filter | Observable result |
| --- | --- | --- |
| A01 | `a01_late_sampling` | One 400-token request. Unreported amounts progress through 400, 400, 0 and 400. |
| A02 | `a02_model_selection` | Provider evidence determines the observed price. Configuration alone leaves the price unknown. |
| A03 | `a03_` | Root session and child thread identities are checked separately. Native children retain disjoint requests. |
| A04 | `a04_` | One primary in either order. A matched exec and native interval count 400 once. Competing writers cannot both win. |
| A05 | `a05_reject_ambiguous` | Unresolved overlap blocks the second charge. Verified independent launches can contribute separately. |
| A06 | `a06_` | Pending, confirmed, conflicting and command-exit evidence update the same attempt. |
| A07 | `a07_bound_preview`, `concurrent_replays` | A replacement or a competing owner invalidates a write. A compatible tail and an identical replay are safe. |
| A08 | `a08_` | The endpoint includes all previous turns. 400 + 300 followed by 1,000 yields 700 and 300. |
| A09 | `a09_` | An unproven initial reading contributes no lower bound. Discontinuities cannot authorize subtraction. |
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

- [185](https://github.com/illusion-tech/agent-run-tracker/issues/185).
  `pending_or_ambiguous_native` checks the complete-end guard.
  `joint_tool_results` uses an explicit Codex attempt receipt and a
  native Antigravity planner snapshot. Two pending attempts resolve to
  one failure and one success with 20 ms cumulative time. Each result
  stays on the Run where the attempt began. Automatic reconstruction of
  missing historical Codex initiations is outside this check.
- [186](https://github.com/illusion-tech/agent-run-tracker/issues/186).
  The two partial ends retain 1,000 tokens and two observed requests.
  Exact request coverage stays open. Result confirmation cannot supply
  missing membership, latency, pricing or an independent review.
- [187](https://github.com/illusion-tech/agent-run-tracker/issues/187).
  `joint_return_to_the_first_engine` records Antigravity, Codex and
  Antigravity in three Runs with two directed handoffs. The patch and
  review have distinct output identities. `joint_tool_results` requires
  explicit reviewer evidence. `a_verdict_reached_before` keeps a review
  independent when its reviewer repairs afterwards. The later recheck,
  a tie and a verdict citing a record after the repair count as
  self-checks. A repair record without a native time leaves the earlier
  verdict unknown. These tests exercise recorded handoffs, not automatic
  migration of an active worktree pointer.

## Upgrade and privacy

1. Query `art --json registry lookup --harness "T3 Code"` and
   `art --json ingest capabilities --harness t3tools/t3code/desktop`.
   The installed 0.11.0 returned an unknown lookup and exit 2 for
   capabilities. The checkout advertises guarded Codex versions 1 and 3
   and Antigravity versions 1 and 2. Neither offers automatic location.
2. In an isolated data repository, use the released CLI to record a
   synthetic Codex exec with 300 input and 100 output. Commit that data
   as the local baseline. Rebuild with the checkout and compare the old
   report. Both readings and the original JSONL were unchanged.
   In a separate direct Desktop fixture, 37 responses of 300 input and
   100 output tokens each yielded 14,800 tokens in both builds. The
   original JSONL and all pre-existing task JSON fields were identical.
   The default display changed from a total of 37 to 37 observed with
   an unknown total. Compact `count=37` remained. Doctor reported 37
   members with unknown agents. Both versions passed validation.
3. Add a hosted request on a second task with 200 input and 50 output.
   Replay wrote zero events. The new reader passed `validate` and
   `validate --base <baseline>`. The old reader rejected the mixed
   repository with exit 2. After copying just the public data to a clean
   checkout, `sync rebuild` returned 250 tokens and one seen request
   with no exact count. A whitespace rewrite of an old JSON line passed
   structural validation and failed the baseline check with exit 2.
4. A local `publish --via push --task <task> --dry-run` against a temporary
   bare repository selected one file and left its ref unchanged.
   The data contained no synthetic private marker, selection token or
   input filename. The CLI fixtures also check both output streams and
   rejected previews. No telemetry was published by this procedure.

Upgrade readers and validators first. Update the data repository pin in
a separately reviewed change after release. Keep existing links, entry
declarations, attribution trailers and raw measurements. A legacy model
label cannot become provider evidence during rebuild. See
[compatibility](compatibility.md#hosted-execution-declarations).
