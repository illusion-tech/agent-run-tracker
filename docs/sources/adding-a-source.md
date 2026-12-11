# Adding a source

A source is one upstream record of runs: a log format, an export or a store.
An adapter reads a source and writes records. A harness can have several
sources: Codex has two and Claude Code has two. These are the places a new
source touches, in the order they are usually done.

## 1. Register the harness

A Run names a harness only by its registered ID. Register the harness first,
as [Harness and Model Registries](../registry.md) states, and check which of
its sources are read already.

## 2. Write the contract

Write `docs/sources/<source_id>.md`, named after the source ID, and add its
row to [the index](../adapters.md). The page is the contract that the code,
the tests and the Skill are checked against. It has the shape of the pages of
the newer sources:

1. A title that names the source ID, the file of its adapter and its adapter
   version; `tests/source_pages.rs` compares it with the code:

   ```
   # `<source_id>` (`src/adapters/<file>.rs`, `adapter_version = "<version>"`)
   ```

2. One paragraph on what the source reads.
3. **Capture**, or **The store**: where the input comes from and how a caller
   gets it; what must stay off.
4. **Recognition and engine**: how a file of the source is told from any
   other file, the supported engine range, and the code of each refusal.
5. **Anchor**, or **Session**: what names the upstream session, what of it is
   published, and how a subagent or a child session is treated.
6. **Mapping**: a table from the native evidence to the stored data, one row
   per case. List every value of a status the upstream can write; leave no
   "anything else" row where the values can be listed.
7. **Measured coverage**: the numbers the rules rest on, with their date and
   their machine. They support the rules and are not the rules.
8. **Ranges**: only what differs from [Range import](ranges.md): the unit,
   the start point, when a unit is pending and what a Run declares at
   `art run end`. Leave the section out when the source takes no bounds.
9. **Coverage proof**: the fixture and what a test must require of it.

State each rule from the source and from the code that writes it, not from
what one sample holds. A path the sample never took needs a rule too.

## 3. Add the adapter

1. `src/adapters/<name>.rs` with `pub const SOURCE_NAME` and
   `pub const ADAPTER_VERSION`, and `pub mod <name>;` in
   `src/adapters/mod.rs`. `SOURCE_NAME` is a stable snake_case ID and the
   name of the page. The version changes whenever the mapping changes.
2. `src/identity.rs`: a constant for the source ID and a variant of
   `RecordKey` that states its `source`, its `anchor`, whether it
   `names_request`, and how it is encoded and decoded.
3. `src/rules.rs`: the record rules of the new key, such as `native_binding`
   and `record_kind`.
4. `src/store.rs`: the list of sources in the `run_coverage` view, when the
   source has a coverage gap of its own.
5. `src/usage.rs`: the arm of `Semantics::of` for the source, when its
   input categories add up to the input total (`Input::Partition`) instead
   of overlapping (`Input::Subsets`).
6. `src/main.rs`: the variant of `CliAdapterKind` and its `name()`, the
   `IngestCommand` subcommand, the field of `SourceOutput` (every other
   branch sets it to `None`), the branch of `read_source`, the result of
   `ingest_log`, the arm of `handle_ingest`, and the options that `Inspect`
   rejects for the source. The help text of the options is the command
   reference of the binary: keep it equal to `docs/cli-design.md`.

## 4. Add the tests

- A file of its own, `tests/<name>.rs`, that requires every item of the
  coverage proof of the page. The older sources keep their tests in
  `tests/invariants.rs`; the OTel logs and ZCode have a file each.
- A fixture under `tests/fixtures/<name>/` that carries text which must
  never reach a record in every field the adapter does not read, and a test
  that the records hold none of it.
- `tests/identity.rs`: the key of the source encodes, decodes and refuses
  what is not canonical.
- `tests/cli_workflow/<name>.rs`, registered in `tests/cli_workflow.rs`:
  preview and import agree, a replay writes nothing, each refusal exits
  with code 2 before any write, and the Run passes `art validate`.

## 5. Add the documentation

- The row of [the index](../adapters.md): the adapter version, what the
  source reads, its command and how it selects a Run. Outside the page, the
  index is the one place that states an adapter version.
- `docs/cli-design.md`: the grammar of the command with a line on what it
  reads. What the source maps stays on its page.
- The Skill, `skills/agent-run-tracker/references/`: `ingestion.md` is the
  entry an agent follows to import a source. Give the new source its place
  there and the steps of its own, in that file or in the file it names.
  `SKILL.md` only when the harness needs a rule of its own, such as what
  `--harness-version` states.
- `CHANGELOG.md`: one entry under the version that will hold it.

## Rules for every adapter

- Key a record by what the upstream gives that survives a rewrite of the
  history: a native event ID, or a native message ID with a tool ID. Fall
  back to the source anchor and a logical ordinal only when the upstream
  gives no ID. Take the anchor through the `AnchorResolver` of
  `src/adapters/mod.rs`: the session the file names, or `--source-anchor`
  when it names none. Never use a path, a producer, a byte offset or a
  random value.
- Derive `request_id` and `tool_call_id` from the record key:
  `RecordKey::entity(run_id)`, which is `{run_id}:` plus the key of the
  record. Build keys with `identity::RecordKey` and never format them by
  hand, since free-text segments are escaped and numbers are canonical
  ([architecture](../architecture.md#6-identity-and-write-model-schema-v3),
  section 6).
- Keep the model name as upstream wrote it in `raw_model_id`. Never add a
  provider or rewrite the name: reports derive the canonical model
  ([architecture section 3.4](../architecture.md#34-model-ids-modelrs)),
  and the harness does not decide the provider.
- Validate the token subset: `cache_read_input_tokens <= input_tokens`,
  `cache_write_input_tokens <= input_tokens` and
  `reasoning_output_tokens <= output_tokens`. Never substitute `0` for a
  metric that is unknown or missing: leave it `None` and state the gap.
- Declare the `MetricMode` and the `MetricScope` the source has:
  `MetricMode::Delta` for a delta per request,
  `MetricMode::CumulativeSnapshot` with a complete `CounterStreamKey` for a
  running total; `MetricScope::RunSelf` for the Run and `MetricScope::RunTree`
  when the harness spawns subagents.
- Strip sensitive content at parse time: no prompt, message text, tool
  argument, output, absolute path, secret or billed cost reaches a record.
  `check_public_redaction` rejects what slips through, and a record whose
  `cost_basis` is `billed_actual`.
- Read one upstream record through one source. Two sources of one harness
  share an anchor namespace only when they describe the same upstream
  sessions, as the transcript and the OTel logs of Claude Code do
  ([identity mapping](identity.md)).
