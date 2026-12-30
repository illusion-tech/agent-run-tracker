# Exit codes and JSON errors

[Command reference](../cli-design.md)

Read both streams and check what the command completed before deciding whether to retry.

## 5. Exit code contract

| Exit code | Meaning | Typical causes |
| --- | --- | --- |
| `0` | The command completed. | Check coverage, mapping and validation counts separately. A data repository without `data/v1` can pass with zero files. |
| `1` | Runtime error | No data repository or active Run, unreadable input, a Git or SQLite error, a `validate --base` revision that names no commit, a rejected push or a `gh` failure in `publish` |
| `2` | Validation failure or argument parsing error | An invalid ID or option value, conflicting events, a redaction violation, a published record rewritten or removed against `validate --base` or `publish`, or a Run that is not ready to publish |

### JSON streams and failures

Read the exit status and keep the two streams separate. In JSON mode, ART
writes each warning as one stderr object with `diagnostic_version` and
`warning`. On failure the last diagnostic line is a single JSON object,
even after earlier warnings. `--quiet` preserves JSON receipts. Explicit help
and version flags still request text. Use `art --json version` for version data.

| Invocation in JSON mode | stdout | stderr |
| --- | --- | --- |
| Successful command unless listed below | One command-specific object, possibly pretty-printed | Optional warnings |
| Successful `run list` | One array | Optional warnings |
| `copilot watch` | Zero or more completed import receipts, one per line, including before a later failure | Warnings and, on failure, a final diagnostic |
| Invalid arguments | Empty | A parse diagnostic |
| Failed `validate` or `ingest inspect` with completed checks | The existing detailed check result when available | A diagnostic with `stdout: "receipt"` when present |
| Other failures, including partial writes | Empty | A diagnostic with known receipt fields, including registry, source, selection, finalization and publication details where applicable |

Success shapes are unchanged. Some omit `ok`. In particular, an ended Run
with partial measurement coverage can be a successful command. Check its
coverage separately. Keep diagnostic text and local receipts private.

Every failure has `diagnostic_version: 1`, `ok: false`, `kind`, `phase`
(`parse` or `execute`), `code`, `retry`, `outcome`, `steps` and the historical
`error` text. Use the machine fields to branch. Parsing retains exit `2`
and `kind: "validation"` with codes such as `missing_argument`,
`argument_conflict` and `invalid_value`. An idle `run end` exits `1` with
`no_active_run`. A Run without a linked work item exits `2` with
`run_without_work_item`. A failed dataset check retains the validation
receipt and can also list recognized `violation_codes`, including baseline
changes such as `run_record_rewritten` and `run_file_removed`.

For malformed selectors, `run restore` reports `invalid_run_id` (including
an invalid parent) or `invalid_year_month`. An invalid `run list --task`
reports `invalid_work_item`. When the selected record is missing, `run end`
and `run readiness` report `run_not_found`. Check the dataset, ID and month.
An existing lock refusal keeps its own code. Source checks can return
specific reasons such as `unsupported_mcode_log`, `unsupported_session_events`
or `missing_source_anchor`. A missing hosted selection reports
`unverified_host_selection`. An ambiguous Copilot archive reports
`copilot_ambiguous_session`. An unsupported event version returns
`unsupported_schema_version` both on append (validation, exit 2) and on
`sync rebuild` (runtime, exit 1). The [defer refusals](end.md#defer-the-end)
also carry their rule in `code`.

| `retry` | Caller action | Example code |
| --- | --- | --- |
| `retry` | Retry the same operation within a bounded retry budget. | `preview_remote_read_failed` |
| `wait` | Wait for the condition to clear. Keep existing locks intact. | `lock_held` |
| `preview` | Obtain a fresh preview and review the new selection before confirming. | `stale_selection`, `publication_scope_changed`, `member_scope_changed` |
| `verify_target` | Reconcile the intended target and the completed steps before any further write. | `no_active_run`, `pr_lookup_failed` |
| `authorize` | Obtain the required authorization for that exact operation, or stop. | `merge_authorization_required` |
| `never` | Stop automatic retries. Correct the inputs or investigate locally. | `run_without_work_item`, `validation_failed`, `runtime_error` |

During publication, `run_not_ended` requires checking the selected Run and
`stale_selection` requires reviewing a fresh selection. Both occur before
the push. `merge_authorization_required` applies to the requested base.
If another base has an open PR with auto-merge enabled or in a merge queue,
`other_base_merge_pending` requires `verify_target`. Adding `--auto-merge`
cannot resolve that condition.

For member publication, `member_destination_mismatch` means that the push
targets differ from the reviewed fetch destination. `member_dataset_changed`
indicates a different work-item declaration on the baseline.
`missing_member_endpoint` indicates an absent related Run. These refusals
require `verify_target` and leave the push step at `not_started`. Check the
destination, declarations and required Runs before making a new preview.

A busy deferred or pending record lock returns `lock_held` and `wait` before
the end is written. After an end, a failed `run finalize` cleanup returns
`deferred_cleanup_failed`, `partial` and `verify_target`. The `run_end` step
is `completed` on the first write and `already_done` if the terminal record
was already present. A cleanup retry writes zero events.

`outcome` is `failed` for an ordinary failure, `partial` when a known step
has taken effect before a later failure, or `unknown` when a write needs
verification. Partial results can also contain unknown steps. Both partial
and unknown outcomes require `verify_target`. A named step may be
`not_started`, `completed`, `already_done`, `failed` or `unknown`. For a T3
batch, `steps.targets` gives the completed count, zero-based `failed_index`
and remaining `not_started` count.

For checkpointed imports, the intent precedes the Run write and the
checkpoint confirmation follows it. Inspect the steps for the affected Run.

| Failure | What ART can verify |
| --- | --- |
| Saving the intent | `steps.intent` is `failed` if the journal is unchanged, `completed` if the new intent is present, or `unknown` if neither is proven. Both later steps are `not_started`. |
| Writing Run records | The saved intent gives `partial` and `verify_target`. `steps.intent` is `completed`, `steps.records` is `failed` if the original bytes are intact or `unknown` otherwise, and `steps.checkpoint` is `not_started`. |
| Confirming the checkpoint | The outcome is `partial`. `steps.records` is `completed` or `already_done` and `steps.checkpoint` is `failed`. Counts include the committed Run and earlier targets. |

If the record step is unknown, ART omits the event and duplicate totals
for the batch. A missing count cannot establish zero writes.
A missing step or an empty object gives no assurance of rollback.
Stop automatic writes for an unknown version,
unrecognized guidance, or a missing or malformed diagnostic.
