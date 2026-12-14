# MiniMax Code session log

For `minimax/minimax-code/desktop`, [locate the session](../locating.md)
only within the authorized `v2/sessions` root. One sibling manifest must
confirm the ID. A missing or broken manifest requires manual verification.

`art ingest mcode` reads a MiniMax Code session log
(`<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<session>/messages.jsonl`). Select
this Run by inclusive millisecond bounds on the creation time of each
request. The log holds the replies of one session only, so the totals of the
process stay lower bounds.

For MiniMax Code, save the creation time (`message.timestamp`) of this Run's
first and last request from the session log. The bounds select requests by
that creation time, both inclusive, and the tool calls a selected request
announced follow it. Every record is keyed by the upstream ID that survives a
rewrite of the history — a request by its `responseId`, a tool by its
`toolCallId` — so a log that grows, is rebuilt by compaction or is inherited
by a fork keeps the identity of the records already imported.

```sh
art --json ingest inspect mcode --file "$log" --since-ms "$start" --until-ms "$end"
```

Require `identity.source` to be `minimax_code_session_jsonl`. Check
`range.first_request_at_ms` and `range.last_request_at_ms` against the
verified task boundary. A later tool result follows its request.
`identity.observed_models` can show `MiniMax-M4` resolving to
`minimax/MiniMax-M4`. The API protocol says nothing about the model or
engine version. Leave `--harness-version` out when evidence is missing.

Check the adjacent `manifest.json` for the session ID when available.
ART checks an explicit anchor against that ID and keeps it private.
Recheck `incomplete_tail` after the next complete line. Each preview
and import reports `pending_tools` for calls
that were announced but have no result yet. While the session grows, leave
them deferred; add `--finalize` to both commands only after it has ended.

```sh
art --json ingest mcode --file "$log" --since-ms "$start" --until-ms "$end"
```
