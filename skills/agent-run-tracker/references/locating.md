# Locate a verified desktop session

Use a verified native session ID only within the approved search scope.
Locating a file reads candidate metadata. It does not start a Run or
authorize importing the contents. Return only the needed result and
keep file paths and native identifiers local.

Run `art --json ingest capabilities --harness "$harness"` first and check
`sources[].locate.supported` for the exact main surface and source. If the field
is missing or false, follow the `--file` instructions of the source page. A
shared format or reader name does not show which application made a commit.

Before you search:

- Verify the native session ID independently.
- Obtain permission for a specific local, absolute root. The permission must
  cover reading other candidates, for Codex and Claude possibly through their
  last record, because that is how a match is identified. If access covers one
  known file only, use `--file` directly.
- Never pick the newest session, or widen the search, when evidence is missing.

| Main surface and source | Authorized root and layout | Native evidence |
| --- | --- | --- |
| `minimax/minimax-code/desktop` · [`minimax_code_session_jsonl`](sources/minimax_code_session_jsonl.md) | `v2/sessions` → `YYYY/MM/DD/<session>/manifest.json` | Exact `sessionId` in one manifest. Read only the adjacent `messages.jsonl` and ignore `paths.*`. |
| `openai/codex/desktop` · [`codex_desktop_jsonl`](sources/codex_desktop_jsonl.md) | `sessions` → `YYYY/MM/DD/*.jsonl` | When the header contains both `id` and `session_id`, look up the current thread by `session_meta.payload.id` and verify the root session separately. On legacy logs, metadata `id` and response `session_id` must agree when both are present. A response thread alone is insufficient. |
| `anthropic/claude-code/desktop` · [`claude_code_transcript`](sources/claude_code_transcript.md) | `projects` → `<project>/*.jsonl` | A primary user or assistant record with a matching `sessionId`, `uuid` and `parentUuid`. Subagent directories are excluded. |

## Query, then preview

Set `harness`, `source`, `root` and `id` to the verified values. The result
contains no path, but the command does: keep the invocation private, including
shell tracing.

```sh
art --json ingest locate --harness "$harness" --source "$source" \
  --sessions-root "$root" --source-anchor "$id"
```

Require exit `0`, `status=unique`, `search_complete=true` and `match_count=1`.

- `not_found` or `ambiguous`: check the root, the identity and any copies with
  the owner.
- `unsupported_source`: use `--file`.
- Any error: stop, and resolve it before you retry. An error or a stale result
  never authorizes another file.

To preview the match without handling its path, add `--local` and pipe the JSON
directly into `inspect`. Supply the same root, surface and ID from the
independent evidence: `inspect` repeats the search and rejects a missing or
non-unique result. Keep the path, binding and native ID out of shared
diagnostics, issue text, telemetry and shell logs. For a Codex Desktop session
with inclusive ordinals:

```sh
harness=openai/codex/desktop
art --json ingest locate --harness "$harness" --source codex_desktop_jsonl \
  --sessions-root "$root" --source-anchor "$id" --local |
  art --json ingest inspect codex --located-stdin --harness "$harness" \
    --sessions-root "$root" --source-anchor "$id" \
    --from-ordinal "$first" --to-ordinal "$last"
```

For MiniMax and Claude, use the matching surface, source and adapter (`mcode` or
`claude-code`), with `--since-ms "$start" --until-ms "$end"`. One session can
span several Runs, so verify the bounds separately.

For Claude, the lookup returns the main transcript only:

- Exclude the history copied into a continued session, even if its IDs were
  rewritten. For forks that mix IDs, follow the
  [source page](sources/claude_code_transcript.md).
- Preview and import authorized subagent files, and
  `<session>/subagents/model-calls/calls.jsonl.record` when it exists,
  separately and with the same Run bounds. Engines from 2.1.340 write this
  compaction log.
- Keep OTel exports separate.

Check the result of both commands and the
[preview evidence](ingestion.md#inspect-before-writing). Do not finalize a live
log. If the file changed other than by growing or completing its last line,
verify the session and range again.

The import still needs its own authorization, an independently checked `--file`
and the same bounds.
