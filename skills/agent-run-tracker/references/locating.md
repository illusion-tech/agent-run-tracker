# Locate a verified desktop session

Use `art --json ingest capabilities --harness "$harness"` first. Check
`sources[].locate.supported` for the exact main surface and source. If the
field is missing (including ART 0.6.0) or false, follow the source page's
`--file` instructions. Shared formats and reader names do not establish
which application made a commit.

Before searching, verify the native session ID independently. Obtain
permission for a specific local, absolute root, including reads of other
candidates needed to identify a match. Codex and Claude may require reading
each candidate through its last record. If access covers one known file
only, use `--file` directly. Never pick the newest session or widen the
search when evidence is missing.

| Main surface and source | Authorized root and layout | Native evidence |
| --- | --- | --- |
| `minimax/minimax-code/desktop` · [`minimax_code_session_jsonl`](sources/minimax_code_session_jsonl.md) | `v2/sessions` → `YYYY/MM/DD/<session>/manifest.json` | Exact `sessionId` in one manifest. Read only the adjacent `messages.jsonl` and ignore `paths.*`. |
| `openai/codex/desktop` · [`codex_desktop_jsonl`](sources/codex_desktop_jsonl.md) | `sessions` → `YYYY/MM/DD/*.jsonl` | `session_meta.payload.id` or `token_usage_record.payload.session_id`. Both must agree. A thread ID alone proves nothing about the session. |
| `anthropic/claude-code/desktop` · [`claude_code_transcript`](sources/claude_code_transcript.md) | `projects` → `<project>/*.jsonl` | A primary user or assistant record with a matching `sessionId`, `uuid` and `parentUuid`. Subagent directories are excluded. |

## Query, then preview

For a path-free result, use the verified values for `harness`, `source`,
`root` and `id`. Keep the invocation private, including shell tracing.

```sh
art --json ingest locate --harness "$harness" --source "$source" \
  --sessions-root "$root" --source-anchor "$id"
```

Require exit 0, `status=unique`, `search_complete=true` and `match_count=1`.
For `not_found` or `ambiguous`, check the root, identity and copies with the
owner. For `unsupported_source` use the explicit workflow. On any error,
stop and resolve it before retrying. An error or stale result never
authorizes a fallback file.

For a private handoff, request `--local` on the initial query or repeat it.
Pipe the JSON directly into `inspect`. Keep the path, binding and native ID
out of shared diagnostics, issue text, telemetry and shell logs. Supply
the same root, surface and ID from the independent evidence. The receiving
command repeats the search and rejects missing or non-unique results.
For example, with a verified Codex Desktop session and inclusive ordinals:

```sh
harness=openai/codex/desktop
art --json ingest locate --harness "$harness" --source codex_desktop_jsonl \
  --sessions-root "$root" --source-anchor "$id" --local |
  art --json ingest inspect codex --located-stdin --harness "$harness" \
    --sessions-root "$root" --source-anchor "$id" \
    --from-ordinal "$first" --to-ordinal "$last"
```

For MiniMax and Claude, use the corresponding surface, source and adapter
(`mcode` or `claude-code`) with `--since-ms "$start" --until-ms "$end"`.
One session can span several Runs. Verify the bounds separately. For a Claude
continuation exclude copied history, even if its IDs were rewritten.
Claude lookup returns the main transcript only. Follow the
[source guide](sources/claude_code_transcript.md) for mixed-ID forks and
separately preview and import authorized subagent files and
`<session>/subagents/model-calls/calls.jsonl.record` when present. This
compaction file was first observed on engine 2.1.340. Use the same Run
bounds and keep OTel exports separate.

Check both commands and the [preview evidence](ingestion.md#inspect-before-writing).
Preserve the original prefix and bounds. Do not finalize a live log. If the
file changes beyond an append or completed tail, verify the session and
range again. No Run starts and no events are imported. An authorized import
still requires an independently checked `--file` and the same bounds.
