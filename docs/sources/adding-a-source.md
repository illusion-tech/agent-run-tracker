# Adding a New Harness Adapter
A Run can name a harness only by its registered ID, so register the harness
first ([Harness and Model Registries](../registry.md)). Then use the following
checklist when implementing another adapter.

1. **Create `src/adapters/<harness>.rs`** with explicit constants:
   - `SOURCE_NAME`: stable snake_case identifier (e.g., `"gemini_cli_jsonl"`).
   - `ADAPTER_VERSION`: semver-like string (e.g., `"gemini-cli-0.1"`), bumped whenever mapping semantics change.
2. **Choose `ingest_event_id` carefully**:
   - If the upstream format provides a genuinely globally unique event ID, use it.
   - Otherwise, anchor `ingest_event_id` to `(SOURCE_NAME, source_anchor, logical_record_ordinal)` using `AnchorResolver`. The anchor is the upstream conversation, thread or session ID, or `--source-anchor`. Never use a path, producer, byte offset or random value.
3. **Derive entity primary keys from the record key**: `request_id` and `tool_call_id` are `RecordKey::entity(run_id)`, that is `{run_id}:` plus the key the record describes. Build keys with `identity::RecordKey`; never format them by hand, because free-text segments are escaped and numbers are canonical (architecture section 6.2).
4. **Keep the model name as upstream wrote it** in `raw_model_id`. Never add a provider or rewrite the name: reports derive the canonical model (architecture section 3.4), and the harness does not decide the provider.
5. **Normalize token subsets**:
   - Enforce `cache_read_input_tokens <= input_tokens`, `cache_write_input_tokens <= input_tokens`, and `reasoning_output_tokens <= output_tokens`.
   - Never substitute `0` for unknown/missing metrics—leave them `None`.
6. **Declare accurate `MetricMode` and `MetricScope`**:
   - Use `MetricMode::Delta` for per-request deltas and `MetricMode::CumulativeSnapshot` (with a complete `CounterStreamKey`) for running totals.
   - Distinguish `MetricScope::RunSelf` vs. `MetricScope::RunTree` if the harness spawns subagents.
7. **Strip all sensitive content at parse time**: Never emit prompts, message text, tool arguments, stdout/stderr, absolute paths, secrets, or `billed_actual` costs—`check_public_redaction` will reject them.
8. **Wire into CLI & Tests**:
   - Add the variant to `IngestCommand` and `CliAdapterKind` in `src/main.rs` (supporting both `art ingest <harness>` and `art ingest inspect <harness>`).
   - Add invariant tests in `tests/invariants.rs` covering idempotent re-import, token subset invariants, and redaction compliance.
