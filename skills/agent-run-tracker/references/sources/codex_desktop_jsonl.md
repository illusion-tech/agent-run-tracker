# Codex Desktop native session JSONL

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Verify the session header and original ordinals. Use the hosted procedure for T3 and separate authorization for any child.

`art ingest codex` reads `$log`: the native session file of Codex Desktop, for
`openai/codex/desktop`. It is not the event log of Codex CLI, which has
[its own page](codex_cli_jsonl.md).

If `art ingest codex --help` does not list `--from-ordinal`, the build is older
than `v0.3.0` and does not support this source. It can accept the file and
import nothing, so update it first.

For T3 Code Desktop use the [hosted procedure](../t3.md#hosted-t3-requests)
with an authorized explicit file. A [T3 turn](../t3.md#collect-a-t3-codex-turn)
uses a host ordinal and a completed item. ART derives the native
ordinals from the session file. Check for this capability before
requesting a per-response launch record. The native version
belongs in `identity.runtime_version`. Check `guarded_import.native_tools`
for mixed ranges. A scoped attempt belongs to its initiation range.
With the version listed in `guarded_import.code_mode`, confirm script results
from the runtime header. A wait that saw a running cell is counted in
`binding.native_tools.nonterminal_polls`. It confirms no script outcome.
Leave other unsupported results unknown. Re-preview for late results.
For a late `CommandExecution` item follow the
[T3 turn checks](../t3.md#collect-a-t3-codex-turn). A completion notice alone
cannot establish success.
An environment variable or a matching thread alone cannot identify the
host's individual requests.

For a T3 native child with two session headers, follow the
[verified launch procedure](../t3.md#other-hosted-launches).
Keep the original prefix and select from the child's inclusive
`subagent_history_start_ordinal` or later. Do not carry the parent's
counter into the child or use a direct import for this file.

For direct Codex Desktop use the commands below. [Locate the session](../locating.md)
within an authorized `sessions` root. Verify the session and current thread
separately. Related threads can share a session and start at the same
ordinal. Keep the whole file private. Earlier records supply context and
the cumulative baseline.

Set `$first` and `$last` to the first and the last position of this Run. Both
ends are inclusive. A position is the `ordinal` of a record. In a file without
ordinals, positions start at 0 and count nonblank records. The ranges of two
Runs must not overlap. Never use the native session ID as an ART ID.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --run "$run" --year-month "$month" --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

| Field | Check |
| --- | --- |
| `identity.source` | Must be `codex_desktop_jsonl` |
| `identity.harness_version` | Comes from `session_meta.payload.cli_version`, when it is consistent |
| `range.first_ordinal`, `range.last_ordinal` | Must match the saved positions. The top-level ordinals describe the whole file. |
| `usage_summaries` | Summaries of the cumulative usage, which are not requests |
| `gap_reasons` | Known gaps of the selection |
| `native_tools` | `attempts` includes `confirmed`, `pending` and `unknown`. Check both unresolved groups. |
| `pending_tools`, `incomplete_tail` | Repeats the pending subset, and flags an unfinished last line |

```sh
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --expect-run "$run" --year-month "$month" --file "$log" --from-ordinal "$first" --to-ordinal "$last" \
  --expect-selection "$selection"
```

For a direct import, check that `art --json ingest capabilities --harness
openai/codex/desktop` advertises `direct_tools` as `codex-desktop-tools-1`.
An older writer can omit unanswered calls even when the receipt lists them.
Save both bounds and the owning Run. If a call lacks a result or its text
cannot prove a status, seek a matching structured outcome. To end with
that gap use `--completeness partial --gap-reason unresolved_tool_results`.
Keep missing model responses separate. When the file grows, preview and
reimport the original interval into its original `--run`, even after handoff.
A result beyond the upper bound can resolve that call. Check
`report task` and `outcomes.tools.results` after import. Where available,
compare `runs[].end_declaration` with the current `metric_coverage.tool_results`.
Keep any independent compaction or missing-response gap. Add `--finalize`
only when the log has stopped growing. Unanswered calls then become unknown.

Keep each native position with one owner. Do not reimport a tool already
collected through T3 as a direct Desktop tool, even if the ordinal
changed. When supplementing a direct call on a reverted suffix, keep
the numbered header and any bound T3 responses intact. Check the entire
snapshot for forks, further rollback markers and missing baselines.
An unchanged search without an ID can stay in the original interval
when adding a result for an identified call. After a rollback, use
verified log evidence to distinguish reused ordinals. Direct tools
cannot disambiguate them. Keep a search without an item ID in its
original Run with its original state. If a later snapshot reuses that
position as a result, verify the original log before retrying. For a
rollback binding, check any parent named by the response against the
session header. A response revision still
occupies its first position. For a position conflict, check the session
and source snapshot before retrying. A running web search with a
`success` flag is inconsistent even if the item has no ID.

Keep tools marked `unsupported_tool_type` on one import path. Direct
imports can only identify them by position. A moved copy can count twice
if imported separately through T3.

On `ambiguous_usage_overlap`, the usage at a bound cannot be divided, or a
record already counts it. Try again when the file holds later evidence, with
bounds that contain the whole affected interval. Keep the ranges disjoint, and
never import the same usage twice.

A compaction response counts once at its first record. When its ID matches
the marker and the surrounding counter readings are flat, it cannot offset
later growth. A marker alone supplies no usage. If a marker in the selected
range names a response absent from the whole file, ART records
`missing_compaction_response`. Repeated markers for the same response
count once. Each missing response keeps the total at a lower bound.
Reimport the original range when the log grows. A response outside the
range can clear its own gap without adding its usage. Add one to the
known count if any source on the Run still has only a historical reason.
This is a lower bound until you reimport each such source. End the Run
as partial if evidence is still missing.
Markers with no usable response ID do not establish a call.
