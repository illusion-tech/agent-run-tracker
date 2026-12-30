# Record compatibility

[Architecture](../architecture.md)

Check which historical inputs remain readable and when an original source is needed.

[6.7 Schema Version and Existing Data](#67-schema-version-and-existing-data) ·
[Converting v2 Records](#converting-v2-records) ·
[Collecting v1 Runs Again](#collecting-v1-runs-again) ·
[Records of Preview Builds](#records-of-preview-builds) ·
[Records of Retired Sources](#records-of-retired-sources)

## 6.7 Schema Version and Existing Data

ART reads and writes `schema_version = 3` for Run records and ships no
converter. What a maintainer does with older data depends on what wrote it:

| Records | Treatment |
| --- | --- |
| v2 | Converted once to v3 |
| v1 | Collected again from the private upstream logs |
| Preview builds | Collected again where `art validate` reports `preview_record`; `null` fields on `run_ended` stay |
| Retired sources | Kept in their Run files and never read as usage |

Do this work in a separate copy of the data repository, and replace the
published files only after the reports have been compared.

### Converting v2 Records

v3 changes only how a Run names its work items. `run_started` has no
`session_id` or `task_id`, and each work item is a `task_linked` record
(section 6.5). Every other record keeps its v2 shape, so v2 records are
converted, not collected again:

1. Write `data/v1/datasets.json` with the repository of each dataset.
2. In every Run file, set `schema_version` to 3 on every record, records of
   retired sources included, and remove `session_id` and `task_id` from
   `run_started`.
3. For a `task_id` that was not null, insert one record right after
   `run_started`, with the `task_id` escaped in its identity as in section 6.2:

   ```json
   {"schema_version":3,"ingest_event_id":"art_cli:<run>:task:<escaped task_id>","native_event_id":null,"run_id":"<run>","recorded_at_ms":null,"event_type":"task_linked","task_id":"<task_id>"}
   ```

   A Run without a work item of its dataset's repository is no record of that
   dataset. Move it out of the data repository rather than invent a link.
4. Run `art validate`, without `--base` because every record changes. Compare
   the reports with the copy taken before, and only then replace the published
   files in one change.

### Collecting v1 Runs Again

ART reads no v1 Run record, and the core layer has no v1 compatibility rules. A
Run whose upstream log is no longer available, or was written by an engine
outside the supported range, is not converted; the v2 release notes list such
Runs.

A Run is collected again under its original identity, because commit trailers
and PR records name its ID:

1. Read the identity and outcome from the v1 `run_started` and `run_ended`: the
   Run ID and month, work item, role, harness and its version, parent,
   `base_oid`, start and end times, status, completeness, gap reason and known
   wait. ART does not read them; the operator does.
2. Delete the v1 Run file, then rebuild the ended Run with
   [`art run restore`](../cli/runs.md#run-lifecycle-art-run). It writes
   `run_started`, the work item links and `run_ended` with these values.
3. Import each private log with `--run` and the log bounds saved for it or
   verified in it, as explained below. Link the commits of the Run with
   `art run link-commit --run`.
4. Compare the reports with the copy taken before, explain every difference,
   and only then replace the published Run file.

The bounds of an import are never the start and end of the Run; those serve
only the restore. The request that started the Run usually began before
`started_at_ms`, and a range selects a request by its start. A Run start as the
lower bound therefore drops that request, with nothing pending to show it. A
Claude Code transcript takes the time of the task's first prompt or of the
verified first request, a Codex Desktop log its native ordinals, and an
Antigravity transcript its steps or request times (see the ingestion guide of
the Skill).

### Records of Preview Builds

Preview builds wrote records before the v2 record shape was fixed. ART does not
convert them.

**`model_id` on request records of current sources.** `art validate` reports
such a record as `preview_record`. To recover the Run, delete exactly the lines
that `art validate` reports as `preview_record`, each named by its file and
line, collect the Run again from its private upstream log, compare its reports
with the copy taken before, and only then replace the published Run file. Never
select lines by `model_id` alone: records of retired sources carry it too and
need no deletion. They were written under the whitelist of their time, where
`model_id` was a required string, and `art validate` reads them against it
(section 4).

**`usage_summary`, `raw_usage`, `cost_usd` and `cost_basis` on `run_ended`.**
Preview builds always wrote them as `null`. Every reader of a Run file
(`art validate`, the writer, reports and `sync rebuild`) accepts such a `null`
field in place, because it states nothing, and rejects any other value with its
file and line.

### Records of Retired Sources

Records of the retired sources `claude_code_stream_json` and `claude_code_otel`
stay in their Run files and are never read as usage. They claim only their own
identity, join no anchor and are no counter reading, so no report of any
dataset reads them. The writer writes no new one.

Each marks its Run with the usage gap `retired_source`: the Run is not
complete, and the exact totals of its tree are unknown. `art validate` lists
the records as notices. Collecting the Run again from its original session
transcript restores the observed usage beside them, and nothing is deleted
([Claude Code session transcript](../sources/claude_code_transcript.md)).
