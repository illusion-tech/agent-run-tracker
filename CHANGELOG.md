# Changelog

Each `## <version>` section is reviewed with the version bump and becomes
the notes of that version's GitHub Release; the release workflow adds the
installation steps and the commit it published from. Releases before 0.3.3
are described on their GitHub Release pages.

## Unreleased

### Highlights

- **MiniMax Code session logs** (#44). `art ingest mcode` and
  `art ingest inspect mcode` read the append-only `messages.jsonl` a
  MiniMax Code conversation writes and publish its requests, tool calls
  and PTC child calls. Records are keyed by the upstream ID that survives a
  rewrite of the history — a request by its `responseId`, a tool by its
  `toolCallId`, a child call by its own ID — so a log rebuilt by compaction
  or inherited by a fork keeps every identity, and a record belongs to one
  Run only: an overlapping or whole-log re-import is refused.
  `--since-ms` and `--until-ms` select the requests created in a range,
  together with the tools they announced, which lets one conversation be
  split across Runs. Input tokens are the sum of the uncached input and both
  cache categories, and a reply that was interrupted or failed keeps its whole
  metering as an observed lower bound, never as an exact value; `error` records
  as `failed` and `aborted` as `aborted`. The log states neither a reply-completion time nor
  when a tool call was issued, so request end, latency and tool durations
  stay null; effort, reasoning tokens and cost stay null too, so a Run
  reports observed usage instead of an exact total.

## 0.3.3

### Highlights

- **Dependencies updated past their advisories** (#46). The 0.3.2
  lockfile, which `cargo install --locked` builds, held `serde_json`
  1.0.154 (RUSTSEC-2026-0649, -0650, -0659) and, through `rusqlite` 0.32,
  SQLite 3.46.0 (RUSTSEC-2026-0459). `serde_json` moves to 1.0.157 and
  `rusqlite` to 0.43, which bundles SQLite 3.54.1. CI now checks the
  lockfile for advisories.
- **Released by a workflow** (#47). Once a version bump reaches `main` and
  a maintainer approves the `release` environment, GitHub Actions publishes
  the crate through crates.io trusted publishing, tags the commit and
  creates the GitHub Release from `CHANGELOG.md`, after the advisories and the
  tests pass. No maintainer token is involved.
