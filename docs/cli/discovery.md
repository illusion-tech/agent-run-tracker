# Choose a reader

[Command reference](../cli-design.md)

Check source capabilities, native versions and workflow limits before opening a log.

[Log ingestion (`art ingest`)](#log-ingestion-art-ingest) ·
[Check a workflow offline](#check-a-workflow-offline) ·
[Locating a session](#locating-a-session)

## Log ingestion (`art ingest`)

```sh
art --json ingest capabilities --harness minimax/minimax-code/desktop
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex
```

`capabilities` states which sources ART can read for a harness. Give the exact
registered ID of the main surface. The command is read-only and needs no
configuration, repository, installed harness, credentials or log. It reports
`art_version`, `registry_version`, `harness_id`, `supported` and `sources`.

| Harness ID | Result |
| --- | --- |
| Not registered | Exit code `2` with strict candidates |
| Registered, without a matching source | Exit code `0`, `supported: false` and empty `sources` |
| Registry cannot be loaded | Exit code `1` |

ART reads selected files and exports on demand. It runs no background
collector. Use `--runtime` to select one registered engine. An unknown
engine exits with code 2. A registered pair without a reader succeeds with
empty `sources`. A source's `runtime_id` describes a supported combination.
`version_target` names the field that receives the native version when
available. Both fields can be null. When present, `guarded_import` lists
the extra flags, scope and native range unit for a write. Check
`guarded_import.launch_versions` before using launch schema version 2.
The general preview may understand more records than this scope admits.

Each entry of `sources` describes one source:

- It names the adapter, the source format, the flags in `required_args` and the
  inclusive range selectors in `ranges`. An empty `ranges` means that the
  format has no range selector.
- `guidance` states conditional requirements, such as a session anchor.
- `version_source` names an evidence field for the indicated version when there
  is one. You can omit an unknown version at Run start; preview the same range
  with `art ingest inspect <adapter>` and check the indicated `pending_fields`.
- `locate.supported` tells whether ART can locate a session of the source. If
  it is true, `locate.root` describes the expected directory and
  `locate.required_args` lists the query flags. The `required_args` of the
  source itself describes explicit file selection. Older releases without
  `locate` require `--file`.

Check the actual export before you choose a source, and choose one Claude Code
export per session. OpenCode requires access to the local session store even
for a web or IDE surface.

### Check a workflow offline

Start with the unfiltered JSON query above when the installed build is
unknown. Look for `workflow_schema_version: 1` and the matching
`sources[].workflows` rows. A missing declaration means **undeclared**.
ART 0.12.1 can report `supported: true` for T3 and Codex without declaring
support for copied parent history. Never infer a workflow from that flag,
the ART version, a runtime ID or an adapter name.

```sh
art ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex --workflow inherited-history
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex --workflow incremental-replay --native-version 0.179.0
art --json ingest capabilities --harness openai/codex/cli --workflow incremental-replay --native-version 0.179.0
art --json ingest capabilities --harness anthropic/claude-code/desktop --workflow defer
```

`--workflow` selects rows within each source. It leaves the list of
readers, `supported`, `guarded_import`, `timeline` and the exit codes
unchanged. Without it, JSON includes every workflow. Text output with
either new option explains the requirements and limits. Use `--native-version`
for an independently known engine version (three canonical decimal
numbers, such as `0.180.0`). For T3 also specify `--runtime` to identify
the engine. An invalid version, a missing required runtime or an unknown
workflow exits with code 2.

Match the source, `workflow`, `via` and, where present, `schema_version`.
Rows are alternatives. Never combine the evidence for one with the status
of another. For example, the second command above returns a Codex
`launch` v1 row requiring evidence and a `turn` v4 row with
`status: "unsupported"` and `native_version_match: false`.

| `status` | Decision for that row |
| --- | --- |
| `requires_evidence` | Verify independent evidence or bound local records, then check the actual input. |
| `check_input` | The direct reader can handle this case when the file contains the required records. Inspect it first. |
| `preview_only` | Only the ordinary native preview is available for this purpose. Use `ingest inspect <preview_adapter>`. It cannot authorize the proposed write. |
| `unsupported` | No matching operation, or this route rejects the supplied native version. |
| `undeclared` | The build makes no claim. Treat absent fields, an unknown schema or status, and a missing matching row the same way. |

`via` identifies a direct import, ordinary inspection, launch, turn,
timeline, process meter or deferred record (`direct`, `inspect`, `launch`,
`turn`, `timeline`, `process_meter`, `defer`). `none` has no declared route.
`schema_version` describes the corresponding private evidence or record.
`requires` and `limits` give machine-readable conditions in addition to the
source flags. `native_versions` gives a range or a comma-separated list of
exact versions. Use `native_version_match` for the comparison. It is null
when no version was supplied or the route has no version test. A mismatch
adds `native_version_mismatch` to `limits`. `first_observed` describes a
measurement and imposes no minimum.

| Workflow | What to verify |
| --- | --- |
| `native-child` | A T3 Codex child shares its parent's host thread, instance and session. Verify `native_delegation` and the single child header. A direct Desktop file can identify a thread without establishing a delegation. CLI output cannot prove a native child relationship. The process meter covers only the root thread. |
| `inherited-history` | For a [Codex child with two headers](../sources/codex_desktop_jsonl.md#inherited-native-child-history), require launch v1 and `guarded_import.native_child_history`. Keep the full file and use the inclusive child boundary. Launch v3 describes a revert. |
| `host-delegation` | Query the child's runtime. Require distinct host threads and independent delegation evidence. Codex and Antigravity use a [verified launch](launches.md#import-a-verified-launch). [Delegated Claude threads](t3.md#delegated-claude-code-threads) use timeline v5 and a child Run with a registered parent. |
| `engine-switch` | Check [timeline v5](t3.md#collect-a-t3-task-across-engines) for every measured segment. Start another Run on an engine, instance or native session change, including a return. |
| `compaction` | Inspect a [direct Claude compaction file](../sources/claude_code_transcript.md#compaction-calls) separately. In T3, supply the authorized file with `compactionFileIndex` on timeline v5. A Codex marker alone supplies no usage. For [CLI metering](meter.md#verified-codex-process-metering) verify a matching rollout. |
| `incremental-replay` | Reuse the original targets and verify overlapping records. Re-preview after changes. Revisit an active prefix after the turn ends. Manual replay provides no automatic checkpoint. |
| `checkpoint` | Check [local progress](checkpoints.md#resume-a-checkpointed-collection) support independently. Use explicit bounds on both commands. A `progress_only` route cannot verify a complete end. The timeline evidence version and `sources[].checkpoint.schema_version` describe different records. |
| `defer` | The active Run must link at least one work item (`linked_work_item`) and contain only [bound direct Claude transcript imports](end.md#defer-the-end). Another executor can finalize after the files stop growing. |

For a [direct Claude fork or continuation](../sources/claude_code_transcript.md#session-and-anchor),
set `--since-ms` to the timestamp of the first prompt the new session
wrote. Check that the range excludes copies even if their `sessionId` changed.

For a [MiniMax Code fork](../sources/minimax_code_session_jsonl.md#identity),
stable IDs deduplicate replays within the same Run. For a separate Run,
verify that the selected request creation times cover only its own work.
If inherited records cannot be excluded, skip the import and keep the gap.

For Codex CLI replay, match the original import method. The `direct` row
applies to the whole execution output with its original `--execution-id`.
The `process_meter` v1 row requires Codex 0.179.0. Keep the same Run,
launch and `--primary-source` and preview any changed evidence again.
Never switch to a direct import to replay metered work.

For [Codex compaction](../sources/codex_desktop_jsonl.md#context-compaction),
check whether a selected marker names a response missing from the whole
file. Single-header launch v1 and revert launch v3 reject that selection.
An inherited child on launch v1, turn v4, timeline v5 and direct Desktop
imports retain a gap.

[Copilot OTel](../sources/copilot_otel.md#request-mapping) counts a compaction
as an ordinary finished `chat` span. The reader cannot identify individual
compactions. Inspect reports file-wide diagnostics. Import one complete
session at a time.

For T3 turns and timelines, `encoded_launch_id` requires the exact host
identifiers. Preserve the encoding of the thread inside `runId`.
`no_delegate_root` excludes `thread:delegated-task:` threads from
independent root selection. Check `timeline.delegation` for
`own_run_with_parent` before importing a Claude delegate. A native
Claude subagent file alone has only a `preview_only` route in T3.
For Claude compactions in T3, check that `timeline.compaction_file_index`
declares `enclosed_answered_calls`. Keep any `missing_compactions` gaps.

`input_checked` is always false. This command never reads private logs,
opens a data repository, checks a pointer or starts a Run. Obtain permission
before reading a source and verify the actual selection before writing.

### Locating a session

```sh
art --json ingest locate --harness "$harness" --source "$source" \
  --sessions-root "$root" --source-anchor "$id"
```

`locate` finds the file of one session under a directory that you name. Verify
the surface and the native ID independently, and authorize the complete
candidate search under one absolute local directory. For MiniMax Code, Codex
Desktop and Claude Code Desktop, use the
[desktop layout table and private pipeline](../../skills/agent-run-tracker/references/locating.md).
The search runs only on explicit request. It never selects by recency or
infers a Run.

For Claude Code the result covers the main transcript only. Preview and import
subagent files and the separate
[compaction log](../sources/claude_code_transcript.md#compaction-calls)
`<session>/subagents/model-calls/calls.jsonl.record` one by one with `--file`.
The earliest engine observed for this log is 2.1.340.

| Exit | `status` | Meaning |
| --- | --- | --- |
| 0 | `unique`, `not_found`, `ambiguous` | The layout search completed. Check `match_count` (1, 0 or more than 1 respectively) and `search_complete`. |
| 0 | `unsupported_source` | A valid reader without a locator for this surface. No search, `match_count: null`. |
| 1 | `access_failed`, `missing_log`, `search_incomplete` | A file or directory could not be read, or enumeration failed. |
| 2 | `invalid_arguments`, `invalid_source`, `unsafe_path` | Check the arguments, the declared reader and the authorization boundary. |
| 2 | `missing_manifest`, `invalid_manifest`, `insufficient_evidence`, `identity_conflict`, `mixed_session_ids`, `invalid_log` | The format or the session evidence could not be established. Check the source manually. |
| 2 | `stale_selection`, `redaction` | Discard the handoff. Check the file and the selected range again before you proceed. |

Errors go to stderr without candidate names or private diagnostic text.

**Handoff to the preview.** Only `--local` with a unique result adds
`local.file`, `local.prefix_bytes` and `local.binding`. Paths can contain
native IDs, so keep the entire result private. Pipe it to
`art --json ingest inspect <adapter> --located-stdin` and give `--harness`,
`--sessions-root`, `--source-anchor` and the appropriate range independently.
This mode conflicts with `--file`.

`inspect` repeats the search from the given directory and never opens a path
from stdin. It compares the directory, surface, format, native ID, path, file
identity and the SHA-256 binding of the complete prefix, then parses the
checked bytes. A new duplicate, a replacement, a truncation or a rewrite of
the prefix invalidates the result. The same file may grow, or finish a partial
record where the reader supports it. Retry if a concurrent write interrupts a
scan. Omit `--finalize` for a log that is still being written.

**File access.** ART opens path components relative to directory handles and
rejects traversal, symbolic links, Windows reparse points and inputs that are
not regular files. On Unix systems with search-only directory handles, the
ancestors of the authorized directory need only search permission. The
directory itself and those enumerated under it must be readable and
searchable. Supply a local file system: UNC paths and remote drives are
excluded on Windows, and common network file systems are rejected on Linux.
The backing store of a mounted file system cannot always be identified.

A query is evidence at the time of reading. It locks no writer and does not
attest to the earlier history of the file. ART keeps no index and no lasting
receipt of it, and a query imports and uploads nothing.
