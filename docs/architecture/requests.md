# Usage and membership

[Architecture](../architecture.md)

Identify which requests and tool calls contribute to a Run and where membership is unknown.

## 3.6 What a Run's Usage Counts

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
import](../sources/ranges.md)), like any other session.

Reports state the cost of these calls as the estimated cost of the Agent's
work, never as the bill of the account that ran them.

A Run is `complete` when its records prove that they hold every Agent work call
of the Run. Its totals and request count are then exact. The definition is the
same for every source. What the records prove depends on the source:

- **Codex.** A Desktop thread writes a `token_usage_record` for each of its
  responses, the response of a compaction included, and the record's
  `thread_token_usage` counts it. ART reads these records beside the cumulative
  readings of the thread. A [matched compaction between flat readings](../sources/codex_desktop_jsonl.md#context-compaction)
  counts once and cannot absorb later ordinary growth. A marker with a
  nonblank response ID missing from the entire file leaves the admitting
  Run with `missing_compaction_response`, even without a usage summary.
  Each direct Desktop revision replaces the full set of missing response
  anchors for that source and Run. In the latest revision of each source,
  zero means no missing response and NULL means a historical gap with
  unknown cardinality. Add the known counts and one per Run with any
  such historical gap. Hosted snapshots count distinct unresolved
  responses within their owner. In
  [CLI 0.179.0](../sources/codex_cli_jsonl.md#context-compaction), `turn.completed`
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

  The [report rule](../sources/claude_code_transcript.md#report-rule) defines
  these checks. Any other Run keeps `transcript_unrecorded_calls`, as does
  every Run imported before proofs existed.
- **Claude Code OTel logs.** Every `api_request` is imported, auxiliary calls
  included, because `query_source` is not mapped, and nothing proves that every
  event arrived (`otel_delivery_unconfirmed`). No Run of this source is
  complete, and its observed totals may include calls outside its usage
  ([`claude_code_otlp`](../sources/claude_code_otlp.md)).
- **Claude Code session events.** The growth of the running totals of a session
  covers the main loop, compactions and, as its documentation states, subagents.
  Usage of a model that no request of the turn names is auxiliary and is left
  out. In a turn with a compaction or a subagent, an auxiliary call to the same
  model cannot be told apart, so only the usage that the turn states of its main
  loop counts, as a lower bound (`unseparated_turn_usage`). Nothing proves that
  the file holds every event, and no subagent was measured, so these Runs keep
  `transcript_unrecorded_calls`
  ([`claude_code_session_events`](../sources/claude_code_session_events.md)).
- **MiniMax Code, ZCode and OpenCode.** Their logs and stores do not prove that
  they hold every request, each for reasons of its own, so their Runs keep
  `transcript_unrecorded_calls`
  ([`minimax_code_session_jsonl`](../sources/minimax_code_session_jsonl.md),
  [`zcode_session_store`](../sources/zcode_session_store.md),
  [`opencode_session_store`](../sources/opencode_session_store.md)).

## 3.7 Request membership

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
reader](../cli/evidence.md#independent-request-evidence) accepts an operator-verified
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
