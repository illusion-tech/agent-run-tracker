# Checkpointed collection

[Command reference](../cli-design.md)

Resume Codex Desktop or T3 batches from local progress and verify the remaining tail.

## Resume a checkpointed collection

Use `--checkpoint FIRST LAST` on **both** the preview and confirmation
of a direct Codex Desktop import or a T3 timeline (pages v1 or timeline
v5). These are the original, authorized, inclusive boundaries. Each
batch selects a subset. Direct imports count record ordinals from zero
unless the log provides its own ordinal. T3 counts launches from one.
Choose this mode when the boundaries are known. An open-ended log alone
cannot prove the end of a task.

For example, the owner has verified records 20 through 120 on one
Desktop Run. After importing 20–80 the collector can exit. From a new
process, supply the same dataset and read the local progress before
opening any log.

```sh
art --json --repo demo --data-repo "$data" run checkpoints
art --json --repo demo --data-repo "$data" run checkpoints --run "$id"
```

The filter includes the other Runs in the same collection. Querying
takes no lock, reads no upstream log and requires no active pointer.
The result describes progress at the time of the read. Each entry
in `checkpoints` has these fields.

| Field | Meaning |
| --- | --- |
| `scope` | Adapter, opaque source identity, work items and fixed bounds |
| `confirmed` | Committed intervals with Run ID, storage month, primary `sources` and outstanding gaps. Optional `auxiliary_sources` maps launch ordinals to verified diagnostic file keys. `reassigned` lists former placeholders resolved by another Run |
| `unconfirmed` | Holes and tail of the authorized interval, including deferred writes. Check `confirmed` separately for outstanding evidence gaps |
| `deferred` | Unwritten T3 segments set aside by a later window. Each retains its original Run, month, range and input bindings. These segments confer no coverage |
| `in_flight` | Interrupted or ongoing batch. `committed` counts confirmed writes. An optional `prepared` fingerprint lets ART check whether the next segment reached its Run |
| `sources` | Local file identities and verified byte lengths and digests |
| `next` | Replay a batch, collect a missing range, resolve pending evidence or verify the sources |

After checking the original authorization, the next operator can select
76–120, overlapping the previous range. If the first batch still has a
pending tool, replay the entire affected selection to collect its late
result. Check the preview before supplying its new selection. An
unrelated append can leave the selection valid. A changed selected
prefix or a newly matched tool result needs another preview. Each
confirmation retains a fingerprint of the entire file it read for
the next continuity check. For a checkpointed Desktop import, only the
selection digest caps the log's last observed ordinal at the selected
end. The saved revision keeps the actual file position. The digest
still binds every admission, credit, pending outcome and usage revision.

```sh
art --json --repo demo --data-repo "$data" ingest inspect codex \
  --file "$log" --run "$id" --year-month "$month" \
  --from-ordinal 76 --to-ordinal 120 --checkpoint 20 120
art --json --repo demo --data-repo "$data" ingest codex \
  --file "$log" --run "$id" --year-month "$month" \
  --from-ordinal 76 --to-ordinal 120 --checkpoint 20 120 \
  --expect-selection "$selection"
```

For T3, keep the same `--checkpoint 1 60` on the previews and writes
of launches 1–35 and 31–60. Supply the fresh, bounded projection and
each segment's original Run and month. Keep separate Runs across
executor changes. The task IDs, thread and original bounds identify
the collection. Each measured launch keeps its owner. A missing header
leaves a gap, even if another task measured that ordinal. An active
Codex prefix requires a new preview once its own turn closes. A
timeline with other engines can record progress, but matched messages
alone cannot prove complete turn coverage. Other direct readers have
no checkpoint mode. Use the existing Claude transcript
[deferral](end.md#defer-the-end) when applicable. Detect support via
`sources[].checkpoint.schema_version` in `ingest capabilities`.

Start a checkpoint on linked, open Runs. Look for
`sources[].checkpoint.ended_owner_replay` and
`sources[].checkpoint.batch_auxiliary_logs` in the capability response
before relying on either feature. If one T3 owner ends before
the collection finishes, preview its original segment again with the
same bounds, thread, tasks and owner. For a late turn, replay the
affected range within a recorded segment. An ordinary late import alone
cannot clear the private gap. Replaying can settle another owner's
readiness. It cannot change an existing end or give an ended Run a
new launch. A Code Mode wait that returned a running status counts as
a resolved poll. The script itself still needs a terminal result.

After an interruption, check that the writer has stopped. If ART reports
`partial` or `unknown`, inspect `art run checkpoints --run "$id"` and
the affected Run before writing again. Even a read-only Run file can
leave an `in_flight` intent. Check file access, preserve the journal
and [verify the failed step](diagnostics.md#json-streams-and-failures).
Preview the batch again and review the new selection.
When `sources[].checkpoint.verified_prefix_replay` is
true, you may omit leading T3 segments if ART verifies their committed
Run prefixes. Keep every remaining segment in its original order,
including any ended owners. For example, if A covered 1–5 and B was
interrupted on 6–35, keep `--checkpoint 1 60` and replay B on 6–35.
If only launches 11–60 remain visible, 6–10 still need evidence.
An expired header preserves any previous verified result or pending
tool on its owner. The preview describes the current inputs. Use
`run checkpoints` after confirmation to inspect cumulative gaps.

If all the headers needed to replay an interrupted batch have expired,
check `sources[].checkpoint.resume_after_interruption`. With this capability,
keep the original thread, tasks and checkpoint bounds. Preview the next
legal T3 window **after the entire interrupted batch**. For example,
with `--checkpoint 1 60` and only 11–60 visible, preview 11–60 after
an interruption on 1–10. The same rules apply to `--pages` and timeline
evidence files. Existing timeline ownership and continuity checks still apply.

Review the optional `checkpoint_recovery` in the preview before confirming
with `--expect-selection`. Both arrays use inclusive `first` and `last`.

- `verified` lists segments whose writes ART can prove from the Run
  files. If all of 1–10 reached the Run, the preview can recover that
  progress without the old page. Any pending tools remain pending.
- `deferred` lists segments whose writes cannot be proven. If A wrote
  1–5 and B never wrote 6–10, confirming 11–60 leaves 6–10 in
  `unconfirmed`. Retrieve the original authorized evidence and backfill
  those positions on B, in smaller ranges if needed. Check the remaining
  gaps before declaring a complete end.

Preview alone changes nothing. A changed recovery decision requires
a fresh preview. An overlapping retry of a partially written batch
still needs its full unwritten suffix.

Keep the primary transcript for each Run. A later batch may explicitly
bind an authorized Claude compaction log or Antigravity ACP log, or
omit a diagnostic file it does not use. Preview the new selection.
Once a launch has a confirmed diagnostic file, use that same file
when revisiting the launch. Omitting it preserves the binding.
A different path or changed prefix fails verification. For an interrupted batch,
preserve the original primary and auxiliary bindings of each replayed segment.
If a verified launch has lost its header, ART retains its diagnostic
binding even though the current page can no longer supply it.

For a separately verified T3 or native Codex child, use its own
`--agent-ref child-N`, delegation evidence and reviewed selection
against the same T3 root. This import does not change the root's
checkpoint. A root import on an open checkpointed Run still requires
the checkpoint, and all measured work remains subject to readiness.

A checkpoint only covers the named local data repository and dataset.
Preserve its private `.art/` directory. An empty list in another copy
gives no evidence of completion. Confirm the identity, access and task
boundary independently. A lost checkpoint cannot be recovered from
the shared records alone. Do not broaden the range to compensate.

### Verify sources and finish

Run the readiness query first. Use the second command only if work
succeeded, `can_declare_complete` is true and you verified the full
range. Otherwise [review the blockers](end.md#check-before-the-end).

```sh
art --json --repo demo --data-repo "$data" run readiness \
  --run "$id" --year-month "$month" --checkpoint-source "$log"
art --json --repo demo --data-repo "$data" run end \
  --run "$id" --year-month "$month" --checkpoint-source "$log" \
  --require-ready --status succeeded
```

Repeat `--checkpoint-source` once for each authorized native file in
the collection. ART checks each Run's committed prefix in the dataset.
It reads only the explicitly named native files and checks them again
after computing coverage for a complete end.
It rejects a missing checkpoint when files are supplied. Without
the files, readiness still reports the progress but cannot confirm
complete coverage. The active-pointer form accepts the same options.
Explicit `--run` preserves the pointer.

| Blocker | Recovery |
| --- | --- |
| `checkpoint_replay_required` | Check for a live writer. Re-preview the batch or its remaining T3 suffix. If the old headers have expired, preview a legal window after the entire batch and review any deferred ranges |
| `checkpoint_range_missing`, `checkpoint_pending` | Inspect missing intervals and per-segment gaps. Re-import the affected positions with adequate evidence |
| `checkpoint_sources_required`, `checkpoint_source_unreadable` | Check access and re-supply the original authorized files |
| `checkpoint_source_grew` | Re-preview the affected range. Only append-only growth may advance a prior snapshot |
| `checkpoint_source_changed`, `checkpoint_scope_changed` | Recover the verified source, owners and bounds. A replacement file or changed permission needs separate review |
| `checkpoint_run_changed` | Check every owner's Run file for lost or replaced records. Restore the original committed data before retrying |
| `checkpoint_unsupported`, `checkpoint_missing` | Verify the adapter and private data root. For an ended T3 owner, check the recorded segment. Preserve committed evidence and report any unresolved gap |
| `checkpoint_unavailable` | Preserve the Run files. Check write access and restore the matching private journal and owner index if damaged |

If the journal is unreadable, a valid owner index lets unrelated Runs
continue ordinary imports and ends. An affected Run can still declare
an explicit partial or unknown end without `--require-ready` or
`--checkpoint-source`. Ordinary pending-work checks still apply.

A new complete end on a checkpointed Run enforces readiness even
without `--require-ready`. The Desktop reader always lacks request
latency. This metric stays unknown and visible in coverage, while
verified request and tool collection can finish. Other unresolved
coverage gaps still block a complete end. Use a truthful partial
declaration when evidence cannot be recovered. Neither the query nor
replay ends a Run or publishes anything.
