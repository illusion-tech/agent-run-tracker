# `copilot_cloud_task` (`src/adapters/copilot_cloud.rs`, `adapter_version = "copilot-cloud-0.1"`)

Read-only parser for a GitHub Copilot Agent Tasks API response.

```sh
art --json copilot cloud --file <agent-tasks.json>
```

The API is public preview and reports per-session usage in raw billing units.
The live endpoint states it as a flat integer on the session:

- `sessions[].premium_requests`: whole premium requests consumed by the
  session. This is what `GET .../agents/tasks/{id}` returns today.

The documented preview shape is still accepted:

- `usage.type = "ai_credits"`: `amount` is nano-AI-credits; divide by `1e9` for
  credits.
- `usage.type = "premium_requests"`: `amount` is fractional premium requests.

The reader accepts a single task object (with `sessions`), a `{"tasks": [...]}`
list, or a bare `{"sessions": [...]}`. The live list endpoint returns
`session_count` with a null `sessions`, so a list alone reports `sessions = 0`
and `coverage = "partial"`; fetch the task detail for per-session usage. The
reader keeps raw units, never maps them to tokens or USD, and reports
`coverage = "partial"` unless every session is terminal and states usage.

This capability is report-only. It writes zero ART events: a cloud task
aggregate is not per-call evidence, and it must not be confused with the OTel
primary or the journal reconciliation path. Raw IDs, prompts, branches and error
messages are never included in diagnostics.