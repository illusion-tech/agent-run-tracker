# MiniMax Code session log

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

The session anchor comes from the `manifest.json` next to the log; it is
checked, not published, so no `--source-anchor` is needed. An anchor that
contradicts the manifest fails. Each preview and import reports `pending_tools`: the calls
that were announced but have no result yet. While the session grows, leave
them deferred; add `--finalize` to both commands only after it has ended.

```sh
art --json ingest mcode --file "$log" --since-ms "$start" --until-ms "$end"
```
