# Identity mapping
This table applies the identity model in
[architecture section 6](../architecture.md#6-identity-and-write-model-schema-v3).
Identities and counter streams follow it. The sources and range import entries
marked "new" and the summary and revision kinds are still targets.

| Source | Source anchor | Record identity | Counter identity | Range import |
| --- | --- | --- | --- | --- |
| `codex_cli_jsonl` | `thread.started.thread_id` | `turn.completed` and items by `--execution-id` and logical record ordinal | Anchor; start `"0"` | Record ordinals (new) |
| `codex_desktop_jsonl` | Session ID from `session_meta` or a response | Native `ordinal`, or nonblank record count when absent; responses by `response_id` | Anchor, five token fields | `--from-ordinal` / `--to-ordinal` |
| `claude_code_transcript` | `sessionId` | Requests by `message.id`; unanswered attempts by `api-request` ID; compactions by `requestId` or `sent` UUID; tools by `tool_use` ID | None (delta records) | `--since-ms` / `--until-ms` by request start (new) |
| `claude_code_otlp` | `session.id`, digest in the namespace of `claude_code_transcript` | Requests by `request_id`; failed requests by `client_request_id`; tools by `tool_use_id` | None (delta records) | `--since-ms` / `--until-ms` by request event time |
| `antigravity_transcript` | Conversation ID | Native `step_index` | None (delta records) | `--from-step` / `--to-step`, time bounds |
| `minimax_code_session_jsonl` | None published; the session ID in `manifest.json` only checks `--source-anchor` | Requests by `responseId`; tools by `toolCallId`; child calls by `child_tool_call_id`, else the parent call ID and index | None (delta records) | `--since-ms` / `--until-ms` by request creation time |
| `zcode_session_store` | `session.id`, named by `--source-anchor` | Requests by `logical_request_id` and `attempt_index`; tools by `tool_call_id` | None (delta records) | `--since-ms` / `--until-ms` by turn start |
| `opencode_session_store` | Session ID (`ses_…`), named by `--source-anchor` | Requests by message ID; tools by call ID | None (delta records) | `--from-seq` / `--to-seq` by message `seq` |
| `copilot_otel` | `gen_ai.conversation.id`, hashed | Requests by `gen_ai.response.id`, else `traceId + spanId`; tools by `gen_ai.tool.call.id`; one root `invoke_agent` unit per trace | Anchor; OTel primary meter and key scheme | full file, one source session, explicit `--run` |
| `copilot_session_journal` | `usage.accounting.sourceSessionId` | Requests by `usage.accounting.usageId`; reconciliation only | None (reconciliation) | full journal, explicit `--run` |

- Codex Desktop metadata refinements become revisions of the response record.
- Without an anchor in the log, `--source-anchor` is required.
- A MiniMax Code record publishes no source anchor and no `native_message_id`:
  the session ID in `manifest.json` only checks that `--source-anchor` names the
  same session, and the identity is the upstream native ID alone, so history a
  fork inherits matches the record of its parent session.
- A ZCode record is keyed by its upstream ID alone and carries the digest of
  its session as its anchor ([`zcode_session_store`](zcode_session_store.md)).
- An OpenCode record is keyed by its upstream ID alone, a request by its
  message ID and a tool call by its call ID, and carries the digest of its
  session as its anchor, so history a fork copied matches the record of its
  origin ([`opencode_session_store`](opencode_session_store.md)).
- An identity that names a native ID binds it. A transcript request keyed
  by `message.id` carries that `native_message_id`. Compactions bind the
  request ID (`compact_req`) or fallback UUID (`compact_attempt`) in
  `native_event_id`. A tool binds its `tool_use` ID there. A record is located by
  logical ordinal only when the upstream log gives it no native event ID.
- A transcript coverage proof binds no native ID. Its identity is
  `claude_code_transcript:coverage:<run_id>:cov_<digest>`, the digest of
  its Run, its anchor and the proof as published, which `art validate`
  recomputes ([Claude Code session transcript](claude_code_transcript.md#coverage-proof)).
- A cumulative counter's `owner_id` is its source anchor.
- A MiniMax Code session log records the model replies of one session, not
  every API call of the process, and a ZCode or OpenCode session store does
  not prove that it holds every request, so a Run that holds their requests
  has the coverage gap `transcript_unrecorded_calls`
  ([`minimax_code_session_jsonl`](minimax_code_session_jsonl.md),
  [`zcode_session_store`](zcode_session_store.md) and
  [`opencode_session_store`](opencode_session_store.md)).
- `claude_code_stream_json` and `claude_code_otel` are retired sources
  ([Claude Code session transcript](claude_code_transcript.md), retired
  sources): their records are no usage and mark their Run's usage as missing.
- A Copilot OTel record is keyed by `gen_ai.response.id` alone and falls back
  to `traceId + spanId` only while OTel is that session's primary; a later
  strong ID becomes an alias and never rekeys the call
  ([`copilot_otel`](copilot_otel.md)).
- The Copilot journal reader publishes no request fact: it reconciles an
  existing OTel primary ([`copilot_session_journal`](copilot_session_journal.md)).
