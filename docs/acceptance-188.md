# Execution attribution acceptance

This record covers [issue 188](https://github.com/illusion-tech/agent-run-tracker/issues/188)
and its review. For ongoing reader behavior and version limits see
[CLI design](cli-design.md#collect-a-t3-task-across-engines) and
[compatibility](compatibility.md).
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
cargo test --locked --release --jobs 4 --test cli_workflow -- hosted:: --test-threads=6
cargo test --locked --release --jobs 4 --test context --test counter_projection -- --ignored --test-threads=1
```

The case IDs below follow section 5 of the issue in order. The table gives
test name fragments for `cargo test --locked --test cli_workflow -- <fragment>`.
Use `--test request_coverage` for the S-series aggregate checks. Several
assertions share a fixture. The 33 rows count scenarios, not test functions.

## Verification record

The initial Windows workspace run on 2026-12-27 passed 1,189 tests,
including 552 CLI workflow tests. The 115 hosted cases are part of that
total and also passed in release mode. Both opt-in timing comparisons
passed separately in release mode. Formatting, Clippy and Rustdoc with
warnings denied, the release note tests and generation of the Unreleased
section passed.
The follow-up review increased the hosted suite to 125 cases. All passed
in release mode, along with both timing checks. The [PR](https://github.com/illusion-tech/agent-run-tracker/pull/189)
records the complete workspace result for its revision. These checks
do not publish a release or any telemetry.

### Evidence rejections

`launch_errors_match_in_preview_and_write` exercises 14 invalid launch
observations. Both paths identify the same failed check, redact private
values and preserve the original Run. `evidence_messages_localize` checks
a malformed supplement in English and Simplified Chinese. The remaining
hosted rejection cases check the specific code or existing diagnostic,
including claims held by another Run, stale corrections and retry cycles.
See [evidence rejection codes](cli-design.md#evidence-rejection-codes).

### T3 launch evidence

For Codex 0.180.0 a [T3 activity observation](cli-design.md#select-a-codex-turn-from-t3)
can establish the missing host-to-turn link. T3 supplies the host Run
and provider instance. The [timeline item](https://github.com/pingdotgg/t3code/blob/v0.1.18/packages/contracts/src/orchestratorMcp.ts#L629-L655)
belongs to that Run. The [Codex adapter](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts#L705-L710)
marks a native item reference as strong. Match the item ID and kind to
one [native completion](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/protocol/src/protocol.rs#L2269-L2277).
Its thread and turn identify the [usage records](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/protocol/src/protocol.rs#L2499-L2507)
to check against the root lifecycle. Version 4 builds the ordered
request witnesses from this independently selected turn. The caller
still verifies the host observation and which task the work served.

A read-only preview of an interrupted host attempt retained all matched
Codex requests. Their input and output sums agreed with independent
native readings. The missing compaction response remained a gap.
Synthetic cases exercise aborts, missing terminal records, 0.180.0
sampling, history and overlapping Desktop claims. The 0.180.1 and
0.181.0 inputs are synthetic compatibility checks for numbered usage
only. They cannot verify the behavior of another release.

Other launch formats need their own ordered positions and response
identities. A delegation requires separate evidence. The following
signals alone cannot establish the join.

- **Host.** The [T3 0.1.18 Run view](https://github.com/pingdotgg/t3code/blob/v0.1.18/packages/contracts/src/orchestratorMcp.ts#L629-L663)
  exposes attempts and their provider. The [Codex adapter](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts#L2014-L2019)
  sets a [thread variable](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/preview/PortScanner.ts#L101)
  in per-thread shell configuration. [Codex](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/exec_env.rs#L30-L47)
  also identifies the native thread and session. The authorized read-only
  check confirmed the pair for a command. The pair spanned multiple turns.
  It supplies no bounds for the requests attributable to one attempt.
- **Notifications.** The adapter handles [turn usage](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts#L6493-L6528)
  and [hook notices](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts#L6594-L6618).
  Neither exposed a response ID in the fixture below. Codex 0.180.0
  marks [raw response completion](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/app-server-protocol/src/protocol/common.rs#L2214-L2217)
  internal. Its [payload](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/app-server/src/bespoke_event_handling.rs#L1245-L1255)
  lacks the rollout position. The generated experimental server
  notification union omitted it. Raw completions in the authorized
  sample did not identify the selected primary responses.
- **Native observer.** The Codex 0.180.0 [post-request event](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/hooks/src/events/model_request.rs#L22-L35)
  can include `response_id`. The [hook input](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/hooks/src/events/model_request.rs#L118-L143)
  also names the generation, attempt number, session, thread and turn.
  The ID can be [absent on failure or cancellation](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/hooks/src/events/model_request.rs#L63-L99).
  A hook observes native activity. It has no rollout ordinal or T3
  attempt identity.

To reproduce the observer check, use an empty temporary `CODEX_HOME`,
an isolated working directory and a loopback Responses fixture. Register
only a local `PostModelRequest` command in that home. Verify its declaration
with `hooks/list`. Start an app-server thread with the adapter's
`shell_environment_policy.set.T3CODE_THREAD_ID` override. Supply two
completed responses around a synthetic dynamic tool reply in the first
turn and one response in the next. Capture only the fields above and
compare with `token_usage_record` in that fixture's rollout.

All three distinct response IDs joined uniquely by native session, thread,
turn and response ID. Repeating an ID within the first turn left only one
unique join across the two turns. The hook saw a parent-process control
variable in all three calls and the per-thread shell value in none.
This check used a simulated client and fixed responses, without a T3
launch or a live model. No hook was installed in the user's profile.

The fixture's call began before the first usage record. Starting the
read at that record yielded three requests and zero attempts. Starting
at the verified turn boundary yielded the same requests and one attempt.
The duplicate-ID fixture failed native validation.

The activity route works without a hook or access to a T3 database.
It requires a unique item and a supported root lifecycle. Unobserved
attempts, unsupported versions, branches, children and missing response
IDs cannot be reconstructed by matching a time window. A confirmed
turn boundary supplies no evidence that every request was metered.

### Guarded Codex ranges

The nine [native tool tests](../tests/cli_workflow/hosted_codex_tools.rs)
use synthetic launches and exercise the CLI through publication to local
Run files, validation and rebuild. They cover missing or contradictory
evidence, replay, partial ends, stale previews, late updates, concurrent
writers, position ownership across direct and guarded imports, reverts
and the same call ID on different child threads. A mixed range with two
requests and three tools retains 800 tokens. Its three attempts remain
unlinked to individual requests. Late results resolve those same attempts
without adding requests.

The nine [turn tests](../tests/cli_workflow/hosted_turn.rs) use synthetic
projections of a T3 read. They cover stdin and private files, adjacent
turns, duplicate host and response identities, changing usage after
preview, script result headers, conflicting cells, intermediate polls
and lookalike output. An active prefix reports 300 input and 100 output
tokens with an unknown total. The closed turn reaches 800 tokens after
replay and rebuild. A missing compaction response leaves a lower bound.
Its matching late measurement resolves the gap even after the Run ends.

A second synthetic CLI check used the [portable Skill](../skills/agent-run-tracker/references/ingestion.md#collect-a-t3-codex-turn)
from Run start through two imports, validation and a cold rebuild.
Replaying either selection added zero events. In a separate two-task
fixture, two adjacent turns retained 400 and 521 tokens respectively.
Reusing the same host Run for the second task failed with
`conflicting_host_claim` before any write.

A separate authorized read-only check used the CLI preview against
completed T3 Runs and a growing Run in a native session. Assistant
messages, commands and dynamic tools each identified a root turn.
The selection's observed input, output, cache reads, cache writes and
reasoning matched independent sums of the selected response deltas.
The previews left the isolated target Run unchanged. All writes used
synthetic evidence. No user session, identifiers or private observations
are in the fixtures.

In the initial reading, matched Code Mode outputs lacked a structured
success flag. The [runtime header](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/tools/code_mode/output.rs#L20-L70)
and [script result mapping](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/tools/code_mode/mod.rs#L325-L338)
supply the state on the pinned runtime. Only a matching cell within
one turn connects a later wait to an earlier yield. A wait returning
a live cell is a separate observation. No nested command status or
script output body was used to establish the outer result.

### Engine switches on one task

The `hosted::timeline` tests use explicit synthetic T3 launches and
native files. Codex, Claude Code, Antigravity and a second Codex
session use four ART Runs. Each session starts its own native positions.
The task observes 1,200 input and 350 output tokens. Its three runtime
groups and four root agents each conserve 1,550 tokens. A continuing
Codex session can change model in one Run. Switching provider instances
or starting a new native session on the same instance requires another
target. A missing ordinal or unverified middle file also separates
two sessions, including a return to the same native session. The
late-switch test records two Codex turns, inserts a Claude Code turn
between them and replays the full selection. The three requests retain
700 input and 250 output tokens after a rebuild, with no further writes.

The tests omit an intermediate launch, omit its file, truncate the
metadata window and provide later observations. A missing turn blocks
a total even between separate imports. Replay, opposite import orders,
direct Claude overlap, stale selections and the privacy of the ledger
are checked after rebuilding the projection. A whole-task preview checks
all targets together before writes. Conflicting Desktop summary and
reconnect owners are rejected in either incremental order and on
offline rebuild. `offline_revert_suffix` also rejects an unbound ordinal
that could duplicate a hosted response. `timelines_preflight_all` checks a
changed amount, a newly disclosed output and a matching short prefix.
The first two leave every target untouched. `filling_a_same_session_gap`
replays three Codex turns on their original two targets after backfill.
Interrupted writes recover per Run. Member
and comparison reports preserve missing usage. An interleaved task can
explain a measured ordinal between batches without transferring tokens.
The Claude tests distinguish terminal messages from a pending tail and
match server web search IDs.

A separate read-only preview followed a real switch from Codex to
Claude Code and back. It assigned the three consecutive segments to
distinct synthetic Run targets. Input and output amounts for each
segment agreed with independent sums of native usage. The preview
left the target files unchanged. The observed Claude messages establish
a lower bound without proving complete coverage.

- **Claude Code.** T3's [streaming block identity](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.ts#L13885-L13904)
  and [tool identifiers](https://github.com/pingdotgg/t3code/blob/v0.1.18/apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.ts#L14873-L14908)
  pass through the [item ID allocator](https://github.com/pingdotgg/t3code/blob/v0.1.18/packages/provider-core/src/server/IdAllocator.ts#L203-L206).
  The reader folds repeated blocks by message ID, consistent with the
  [SDK usage guidance](https://code.claude.com/docs/en/agent-sdk/cost-tracking).
  An authorized read-only preview on Claude Code 2.1.358 matched the
  independent native input and output sums both per turn and in one
  batch. The isolated data directory stayed unchanged.
- **Antigravity.** The [ACP adapter](https://github.com/pingdotgg/t3code/blob/v0.1.18/packages/provider-acp/src/server/adapter.ts#L6773-L6818)
  scopes tool activity to a provider session. The tests accept only a
  unique matching planner call or an independent position and timestamp
  witness in the same session. An additional path verifies a T3 message
  step against a full transcript and ordered response IDs in an explicit
  ACP server log. A read-only Codex → Antigravity → Codex preview found
  no shared tool IDs. Using the server log without manual step selection
  reproduced the independent native usage sums on two previews. Writes,
  duplicate IDs, wrong sessions and changed logs use synthetic fixtures.
  This confirms the observed responses only. The two
  `respects_message_intervals` tests check that tool and explicit
  selections count only the witnessed request. Inserting a user input
  between it and a mapped message blocks preview and write and leaves
  all Run files byte-identical. `late_response_id_on_an_unselected_step`
  keeps 600 tokens from becoming 1,200 in either order.
  `a_full_transcript_rechecks` rejects a newly visible intervening user
  input across tool, explicit and ACP selections.
- **Coverage.** The [T3 Run view](https://github.com/pingdotgg/t3code/blob/v0.1.18/packages/contracts/src/orchestratorMcp.ts#L629-L672)
  lists at most 50 recent Runs. Older activity pages cannot recover all
  missing Run metadata. Neither model/day totals nor context occupancy
  can assign usage to a skipped launch. The CLI test
  `overlapping_host_windows_keep_early_turns_when_they_roll_out_of_view`
  imports 1–35 and 31–60. A rebuild returns 60 requests and 24,000 tokens.
  A separate check of the [agent example](../skills/agent-run-tracker/references/ingestion.md#long-t3-threads)
  combined three overlapping windows of 50 synthetic launches into 100
  unique entries, rejected inconsistent identities and omitted a stale
  running entry.

### Other reader limits

- **Codex process metering.** `a23_known_codex_work` keeps all 400 tokens
  unassigned by model even after attaching a verified rollout and binding
  the root agent. Both estimates are null. A model receipt is rejected
  with `conflicting_codex_meter`. This scope is specific to the optional
  0.179.0 process meter. The [Codex 0.180.0 protocol](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/protocol/src/protocol.rs#L2499-L2507)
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

- [185](https://github.com/illusion-tech/agent-run-tracker/issues/185).
  `pending_or_ambiguous_native` checks the complete-end guard.
  `joint_tool_results` uses an explicit Codex attempt receipt and a
  native Antigravity planner snapshot. Two pending attempts resolve to
  one failure and one success with 20 ms cumulative time. Each result
  stays on the Run where the attempt began. The [guarded Codex cases](#guarded-codex-ranges)
  also cover native calls inside verified request ranges. Reconstruction of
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
  verdict unknown. `withdrawing_a_repair_label` checks the same ordering
  after label withdrawal and a cold rebuild. `a_repair_link_precludes`
  verifies a 300-token repair and a 400-token recheck on a shared Run.
  The pooled variant retains 600 assigned tokens and 300 pooled tokens.
  Moving the repair to another task restores independent acceptance.
  `a_later_delegation_proves` covers split registrations and withdrawal
  after the original unassigned import.
  `a_delegated_planner_still` preserves the repairer's identity through
  partial registration and withdrawal. `native_tool_times_bound` covers
  the inclusive entry and exclusive cutoff. `moving_the_last_output_member`
  checks the detached receipt and the remaining 400 tokens across reports.
  Withdrawing a reviewer or contributor label cannot produce an
  independent pass. These tests
  exercise recorded handoffs. They leave the active worktree pointer
  unchanged during a handoff.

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

1. Query `art --json registry lookup --harness "T3 Code"` and
   `art --json ingest capabilities --harness t3tools/t3code/desktop`.
   The installed 0.11.0 returned an unknown lookup and exit 2 for
   capabilities. The checkout advertises guarded Codex versions 1, 3 and 4
   and Antigravity versions 1 and 2. All three engines, including Claude
   Code, advertise the version 5 timeline. None offers automatic location.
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
