# GitHub Copilot session journal

[Copilot OTel import](copilot_otel.md#import) · [Read coverage](../reconciliation.md#read-full-results)

**Before you begin.** Import the matching OTel session first. A successful comparison still leaves delivery unconfirmed.

`art ingest copilot-session` reads `$log`: the journal that GitHub Copilot
persists for a session, such as
`~/.copilot/session-state/<session-id>/events.jsonl`.

The journal only checks an import of the [OTel file](copilot_otel.md). It writes
no record and cannot add usage that the OTel file misses. Import the OTel file
of the session first.

```sh
art --json ingest inspect copilot-session --file "$log"
art --json --repo "$repo" --data-repo "$data" ingest copilot-session --file "$log" --run "$run" --year-month "$month"
```

In the preview, read the object `phase0_copilot_session`. The check needs
`usage_records` above 0, `source_sessions` equal to 1 and
`usage_sequences_complete` equal to `true`.

The second command compares the calls of the journal with the imported records
of the same session. It always reports `events_written: 0`. Check
`reconciliation`:

| Result | Meaning |
| --- | --- |
| Exit 0 | Every call of the journal is imported, and no token count differs |
| `primary_calls_without_usage` above 0 | Imported calls that the journal does not state |
| `copilot_primary_missing` | The OTel file of the session is not imported |
| `copilot_secondary_unmatched_call` | A call is missing from the imported records |
| `copilot_reconciliation_field_conflict` | A token count differs from the imported one |

For a missing call, check whether the OTel file has grown and import it again.
If the call is still missing, OTel never recorded it, so keep the Run partial. A
successful check does not make the Run complete either: keep
`otel_delivery_unconfirmed`.
