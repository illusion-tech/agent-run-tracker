# Adding a source

An adapter reads one format, export or store. One harness may have
several adapters. Start from the [source index](../adapters.md) and
follow the five steps below. Finish with
`cargo test --locked --test source_pages` to check the contract title
and version, then run the workspace suite to verify actual behavior.

## 1. Register the harness

A Run names a harness only by its registered ID. Register the harness first, as
[Harness and Model Registries](../registry.md) states, and check which of its
sources are already read.

## 2. Write the contract

Write `docs/sources/<source_id>.md`, named after the source ID, and add its row
to [the index](../adapters.md). The code, the tests and the Skill are checked
against this page. It has these parts:

1. A title that names the source ID, the file of the adapter and the adapter
   version. `tests/source_pages.rs` compares it with the code:

   ```markdown
   # `<source_id>` (`src/adapters/<file>.rs`, `adapter_version = "<version>"`)
   ```

2. One paragraph on what the source reads.
3. **Capture**, or **The store**: where the input comes from, how a caller gets
   it and what must stay off.
4. **Recognition and engine**: how a file of the source is told from any other
   file, the supported engine range and the code of each refusal.
5. **Anchor**, or **Session**: what names the upstream session, what of it is
   published and how a subagent or a child session is treated.
6. **Mapping**: a table from the native evidence to the stored data, one row per
   case. List every value of a status that the upstream can write. Use an
   "anything else" row only where the values cannot be listed.
7. **Measured coverage**: the numbers that the rules rest on, with their date
   and their machine. They support the rules and are not rules themselves.
8. **Ranges**: only what differs from [Range import](ranges.md), which is the
   unit, the start point, when a unit is pending and what a Run declares at
   `art run end`. Leave the section out when the source takes no bounds.
9. **Coverage proof**: the fixture and what a test must require of it.

State each rule from the source and from the code that writes it, not from what
one sample holds. A path that the sample never took needs a rule too.

## 3. Add the adapter

1. `src/adapters/<name>.rs`, with `pub const SOURCE_NAME` and
   `pub const ADAPTER_VERSION`, and `pub mod <name>;` in `src/adapters/mod.rs`.
   `SOURCE_NAME` is a stable snake_case ID and the name of the page. The version
   changes whenever the mapping changes.
2. `src/identity.rs`: a constant for the source ID, and a variant of `RecordKey`
   that states its `source`, its `anchor`, whether it `names_request`, and how
   it is encoded and decoded.
3. `src/rules.rs`: the record rules of the new key, such as `native_binding` and
   `record_kind`.
4. `src/store.rs`: add source-specific gaps to `common_run_gaps`. Sources
   whose requests alone prove only a lower bound belong in the `run_gaps`
   query in `prepare_coverage`.
5. `src/usage.rs`: the arm of `Semantics::of` for the source, when its input
   categories add up to the input total (`Input::Partition`) instead of
   overlapping (`Input::Subsets`).
6. `src/capabilities.rs`: the entry of the source in `SOURCES`, which
   `art ingest capabilities` returns: the harness IDs, the adapter, the format,
   the required options, the ranges, the version evidence and the pending
   fields.
7. `src/inspect.rs`: the position or time fields that the `range` of a preview
   reports for the source.
8. `src/main.rs`: the variant of `CliAdapterKind` and its `name()`, the
   `IngestCommand` subcommand, the field of `SourceOutput`, the branch of
   `read_source`, the result of `ingest_log`, the arm of `handle_ingest`, and
   the options that `Inspect` rejects for the source.
9. `locales/en/` and `locales/zh-CN/`: the help text of the command and of its
   options, and every message a person reads. The help text is the command
   reference of the binary, so keep it consistent with `docs/cli-design.md`.

## 4. Add the tests

- `tests/<name>.rs`, which requires every item of the coverage proof of the
  page. The Codex, Antigravity and MiniMax Code sources have their tests in
  `tests/invariants.rs`; every other source has files of its own.
- A fixture under `tests/fixtures/<name>/`. Every field that the adapter does
  not read carries text that must never reach a record, and a test requires that
  the records hold none of it.
- `tests/identity.rs`: the key of the source encodes and decodes, and refuses
  what is not canonical.
- `tests/cli_workflow/<name>.rs`, registered in `tests/cli_workflow.rs`: preview
  and import agree, a replay writes nothing, each refusal exits with code 2
  before any write, and the Run passes `art validate`.

## 5. Add the documentation

- The row of [the index](../adapters.md): the adapter version, what the source
  reads, its command and how it selects a Run. Apart from the page itself, the
  index is the one place that states an adapter version.
- `docs/cli-design.md`: the grammar of the command, with a line on what it
  reads. The mapping stays on the page of the source.
- The Skill, `skills/agent-run-tracker/references/`: a row in `ingestion.md` and
  a page `sources/<source_id>.md` with what an agent runs and checks. Change
  `SKILL.md` only when the harness needs a rule of its own, such as what
  `--harness-version` states.
- `CHANGELOG.md`: one entry under the version that will hold it.

## Rules for every adapter

### Identity

- Key a record by what the upstream gives that survives a rewrite of the
  history: a native event ID, or a native message ID with a tool ID. Fall back
  to the source anchor with a logical ordinal only when the upstream gives no
  ID. Never use a path, a producer, a byte offset or a random value.
- Take the anchor through the `AnchorResolver` of `src/adapters/mod.rs`: the
  session that the file names, or `--source-anchor` when it names none.
- For ordinary JSONL backfill, report each distinct session the adapter
  actually retained through `preview::Evidence::observe_session`. Use the same
  resolved identity as the parser, after session selection. The shared check
  rejects missing, ambiguous or conflicting evidence. Test a matching import
  and a different native session under the same registration declaration.
- Build keys with `identity::RecordKey` and never format them by hand, because
  free-text segments are escaped and numbers are canonical ([architecture
  section 6](../architecture/execution.md#6-identity-and-write-model-schema-v3)).
- Derive `request_id` and `tool_call_id` from the record key:
  `RecordKey::entity(run_id)`, which is `{run_id}:` plus the key of the record.
- Read one upstream record through one source. Two sources of one harness share
  an anchor namespace only when they describe the same upstream sessions, as the
  transcript and the OTel logs of Claude Code do
  ([identity mapping](identity.md)).

### Models and usage

- Keep the model name as upstream wrote it in `raw_model_id`. Never add a
  provider or rewrite the name: the harness does not decide the provider, and
  reports derive the canonical model
  ([architecture section 3.4](../architecture/measurements.md#34-model-ids-modelrs)).
- Validate the token subsets: `cache_read_input_tokens <= input_tokens`,
  `cache_write_input_tokens <= input_tokens` and
  `reasoning_output_tokens <= output_tokens`.
- Never substitute `0` for a metric that is unknown or missing. Leave it `None`
  and state the gap.
- Declare the `MetricMode` of the source: `Delta` for a delta per request, or
  `CumulativeSnapshot` with a complete `CounterStreamKey` for a running total.
- Declare the `MetricScope`: `RunSelf` for the Run itself, or `RunTree` when the
  harness spawns subagents.

### Privacy

Strip sensitive content at parse time: no prompt, message text, tool argument,
output, absolute path, secret or billed cost reaches a record.
`check_public_redaction` rejects what slips through, and any record whose
`cost_basis` is `billed_actual`.
