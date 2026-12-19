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

## Task and session fields

The API exposes the task ID, state, model, branch and ref, the created,
updated and completed times, and per-session usage. A session also carries its
agent slug, `premium_requests` and the resource state it links.

## Limits

The API offers no stable per-event or per-token source contract. Usage is an
aggregate attached to a session, so it is stored as the raw `type + amount`
pair and converted only in the display and report layer. It is never mapped to
tokens or USD, never fed into the local events adapter, and never claimed as a
per-call fact.

| Usage type | Amount |
| --- | --- |
| `ai_credits` | nano units; divide by 1,000,000,000 for AI credits |
| `premium_requests` | premium request billing units, may be fractional |

Reading the API needs the Agent tasks repository permission. The capability
contract records that a user access token or fine-grained PAT works and does
not assume a GitHub App installation access token is accepted.

A session the SDK created and keeps controlling can subscribe to live events;
an existing App or web cloud task is never assumed to expose the same events
locally. The enterprise usage metrics API only supports daily or per-user
reconciliation and never replaces an ART Run record. Any other usage-records or
streaming surface GitHub offers for a particular deployment is a separate
surface that needs its own review, not something every cloud user has.