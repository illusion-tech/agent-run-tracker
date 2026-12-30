# Identity mapping

Use the [identity model](../architecture/execution.md#6-identity-and-write-model-schema-v3)
to check three different things before replaying a source.

- The **source anchor** identifies the upstream session or stream.
- The **record identity** distinguishes records within that source.
- The **counter identity** groups cumulative readings for delta calculation.

The [source index](../adapters.md#sources) covers how to select a Run.

The execution surface and runtime declaration have independent identities.
The [root declaration](../architecture/execution.md#root-runtime-declarations) is a
Run-local fact. It does not change any source anchor, record key or counter
in this table. Previewing the same native file under a host grants no new
ownership claim. A [hosted request](../architecture/execution.md#hosted-request-evidence)
keeps the native record key and has a separate, Run-scoped binding. For Codex
the binding claims the thread-scoped response and reserves the alternate
CLI thread meter. A suspected overlap must be resolved before adding work.

| Source | Source anchor | Record identity | Counter identity |
| --- | --- | --- | --- |
| `codex_cli_jsonl` | `thread.started.thread_id` | `turn.completed` and items by `--execution-id` and logical record ordinal | Anchor; start `"0"` |
| `codex_desktop_jsonl` | `session_meta.id` identifies the current thread when the header separately gives the root session. Older logs use the session ID from metadata or a response | Native `ordinal`, or the count of nonblank records when the file has none. Copies of one response share its first position | Anchor, five token fields |
| `claude_code_transcript` | `sessionId` | Requests by `message.id`; unanswered attempts by `api-request` ID; compaction calls by `requestId`, else by the UUID of `sent`; tools by `tool_use` ID | None (delta records) |
| `claude_code_otlp` | `session.id`, digest in the namespace of `claude_code_transcript` | Requests by `request_id`, else by `client_request_id`; failed requests by `client_request_id`, else by `request_id`; tools by `tool_use_id` | None (delta records) |
| `claude_code_session_events` | `session_id`, digest in the namespace of `claude_code_transcript` | Usage of a turn by the `uuid` of its `result` and the model; tools by `tool_use` ID | None (delta records) |
| `antigravity_transcript` | Conversation ID | Native `step_index` | None (delta records) |
| `minimax_code_session_jsonl` | None published; the session ID in `manifest.json` only checks `--source-anchor` | Requests by `responseId`; tools by `toolCallId`; child calls by `child_tool_call_id`, else by the parent call ID and index | None (delta records) |
| `zcode_session_store` | `session.id`, named by `--source-anchor` | Requests by `logical_request_id` and `attempt_index`; tools by `tool_call_id` | None (delta records) |
| `opencode_session_store` | Session ID (`ses_…`), named by `--source-anchor` | Requests by message ID; tools by call ID | None (delta records) |
| `copilot_otel` | `gen_ai.conversation.id` | Requests by `traceId + spanId`, with `gen_ai.response.id` as an alias; tools by `gen_ai.tool.call.id`; one root `invoke_agent` unit per trace | None (delta records) |
| `copilot_session_journal` | `usage.accounting.sourceSessionId` | Requests by `usage.accounting.usageId`, for reconciliation only | None (reconciliation) |

A log that names no anchor needs `--source-anchor`, except for MiniMax Code,
which publishes none. A cumulative counter's `owner_id` is its source anchor.

An identity that names a native ID binds it: the record states the same ID in
`native_event_id`, or in `native_message_id` for a message of a Claude Code
transcript.

## Session transfers and retrospective bounds

Keep the provider and instance in the private session identity. Reuse that
identity when returning to a native session after another executor's Run.
The [registration receipt](../cli/runs.md#run-identity-and-clocks) binds
control or a historical selection. It leaves native request keys,
initiating tools, attribution and cumulative counter baselines unchanged.
Use the original Run and original range when a result arrives late.
Backfill uses inclusive physical JSONL lines for the private byte digest.
For ordinary collection the same verified bytes go to the reader. Its own
selection can further restrict that input. Keep explicit original ordinals
for a numbered suffix. A backfill import receipt links the registration to
the exact public measurements added by that import.

## Notes by source

- **Codex Desktop**: later metadata for a response becomes a revision of its
  record. A revision reserves the original response position even when
  imported first. A direct tool and a T3 tool cannot both claim the same
  native position. Each verified rollback log has its own positions.
  A direct tool cannot distinguish rollback logs, so any verified
  suffix entry at its thread and ordinal blocks that direct claim.
  Moving a T3 call within its log preserves its attempt and Run.
  A tool with no native ID keeps its original evidence and Run.
  A direct tool keeps the entity at `<anchor>:ord:<n>` for the life
  of the call. The `native_item_id` of a joinable tool is a one-way digest
  of the source thread anchor, the call or search namespace and the private ID.
  A guarded locator's `desktop_call` uses the same digest. It prevents a
  direct claim at a different position while preserving the scoped T3 ID.
  For T3, the pair of scope and digest identifies a single native attempt.
  The scope includes provider instance, session and thread. A direct call
  digest cannot move to another position or Run. Stronger observations
  append `:tool:<stage>` to the original record key. Stage 1 finalizes a
  missing result, 2 adds a statusless output and 3 confirms a terminal.
  Intermediate stages may be absent. The initiation, name, kind, start
  and digest must agree. Replays preserve the original record and member.
- **Claude Code session transcript**: a request keyed by `message.id` carries
  that `native_message_id`. A compaction call binds its request ID
  (`compact_req`) or the fallback UUID (`compact_attempt`) in `native_event_id`,
  and an unanswered attempt or a tool binds its own ID there. A
  [coverage proof](claude_code_transcript.md#coverage-proof) binds no native ID.
  Its identity is `claude_code_transcript:coverage:<run_id>:cov_<digest>`, the
  digest of its Run, its anchor and the proof as published, which `art validate`
  recomputes.
- **MiniMax Code**: a record publishes no source anchor and no
  `native_message_id`, and its identity is the upstream native ID alone. History
  that a fork inherits therefore matches the record of its parent session.
- **ZCode**: a record is keyed by its upstream ID alone and carries the digest
  of its session as its anchor
  ([`zcode_session_store`](zcode_session_store.md)).
- **OpenCode**: a record is keyed by its upstream ID alone and carries the
  digest of its session as its anchor. A fork gives the history it copies new
  message IDs, so copied messages are recognized and never published
  ([`opencode_session_store`](opencode_session_store.md#forks)).
- **Copilot OTel**: the first import of a session registers OTel as its meter
  and fixes the key scheme of its calls, so an ID that arrives later becomes an
  alias and never rekeys a call. A session with the retired scheme
  `otel_response_id_v1` stays readable and takes no import. Identities hold
  digests, so the records state no native ID. Both Copilot sources use the
  source name `copilot_session` in identities and anchors
  ([`copilot_otel`](copilot_otel.md)).
- **Copilot journal**: the reader publishes no request fact. It reconciles an
  existing OTel primary
  ([`copilot_session_journal`](copilot_session_journal.md)).
- **Retired sources**: records of `claude_code_stream_json` and
  `claude_code_otel` claim only their own identity, are no usage and mark their
  Run's usage as missing
  ([retired sources](claude_code_transcript.md#retired-sources)).
