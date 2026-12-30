# GitHub Copilot OTel logs

[Choose a reader](../ingestion.md#choose-a-reader) · [Review the selection](../ingestion.md#inspect-before-writing) · [Finish](../ingestion.md#finish-once)

**Before you begin.** Select the session explicitly and check pending calls before reimporting. Never mix hook installation with an import.

`art ingest copilot-otel` reads `$log`: the JSON-lines file that GitHub
Copilot's local OpenTelemetry file exporter writes, for the CLI and the App.

## Capture

Enable the exporter before the session starts. An earlier call is not in the
file and cannot be added later. For the CLI, set:

```sh
export COPILOT_OTEL_ENABLED=true
export COPILOT_OTEL_EXPORTER_TYPE=file
export COPILOT_OTEL_FILE_EXPORTER_PATH="$log"
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_CONTENT=NO_CONTENT
```

For the App, use its telemetry settings. Keep content capture off: the import
refuses a file that holds prompt, response or tool content.

## Preview

```sh
art --json ingest inspect copilot-otel --file "$log"
```

This standalone preview describes the whole file. Its `events`,
`requests` and `tools` are always 0, and an empty `redaction_violations` proves
nothing. Read the object `phase0_copilot_otel` instead:

| Field | Check |
| --- | --- |
| `content_attributes` | Must be 0, or the import is refused |
| `source_sessions` | If above 1, the import needs `--session` |
| `pending_calls`, `pending_tools` | Units that an import skips now |
| `canonical_call_candidates`, `tool_spans` | Calls and tool executions in the file |

Copilot writes the root of an invocation only when the invocation ends, so every
call of a running invocation is pending. Import after it ends.

## Import

For an authorized session, [review the target-bound preview](../ingestion.md#inspect-before-writing).
Keep the session selector and destination fixed across both commands.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect copilot-otel \
  --file "$log" --run "$run" --year-month "$month" --session "$session"
art --json --repo "$repo" --data-repo "$data" ingest copilot-otel \
  --file "$log" --run "$run" --year-month "$month" --session "$session" --expect-selection "$selection"
```

- `--run` is required. The active Run is not used.
- `$session` is the `gen_ai.conversation.id` of the session to account. The App
  collects all its sessions in one file, so always pass it for the App.
- An import takes the whole session. All of a session belongs to one Run, and an
  import into a second Run is refused.
- Repeat the import when the session has grown. Records already in the Run are
  skipped.
- `copilot_retired_key_scheme` means that the session is registered with
  `otel_response_id_v1`, a key scheme that only early builds wrote. Their
  sessions with another scheme are not affected. The import fails every time, and
  the old records stay valid. Never edit them: continue with a new Copilot
  session and a new Run.

The file does not prove that it holds every call. End the Run with
`--completeness partial --gap-reason otel_delivery_unconfirmed`; its totals are
lower bounds. A tool whose result the file does not state is recorded as
`unknown`, which is normal for tools of the App that are not shell commands.

The [session journal](copilot_session_journal.md) can check an import, but it is
no source of usage.

## Import repeatedly

`art copilot watch` imports a growing file until it is stopped, and `--once`
runs a single round:

```sh
art --json copilot watch --file "$log" --run "$run" --once
```

Use a single ART release for the watcher, hooks and scheduled rounds.
Before upgrading, stop existing watchers and verify which `art` each
hook resolves on `PATH`. An older reader can discard private rotation
state. If mixed versions ran, reconcile rotated files against the
original Run before resuming.

A round succeeds without importing anything until a request of the session has
finished. Tools that finished earlier are imported with it.

Each round also reads what was added to a rotated file after its last round. To
rotate a file, move it to a name in the same directory that starts with the same
stem, such as `otel.1.jsonl` for `otel.jsonl`. A running Copilot process goes on
writing to the renamed file, and only the next process creates a new one. The
watcher reads both and waits while there is no new file. Do not delete a rotated
file before its processes have ended and each of its sessions has had a round
after that. Keep copies of it in another directory. A file that is created and
rotated between two rounds is not found: import it with
`art ingest copilot-otel`.

The warning `pending_recovery_unavailable` means that a rotated file cannot be
read that has unfinished spans, or that may have grown after its last round.
Tools that name a request in it are held until it is back. Ask the user to
restore it next to the current file, and to leave the files that were rotated
after it there until then: one of them can hold the end of an unfinished
invocation. Only if it is lost for good, import the current file with
`art ingest copilot-otel`: it publishes these tools without their request, and
that cannot be corrected later.

The warning `pending_recovery_given_up` means that so many rotated files cannot
be read that the watcher no longer waits for the oldest. If a request stays
pending after they are back, join them with the later files in order and import
the result with `art ingest copilot-otel`.

The warning `rotated_file_ambiguous` means that several files start like a
rotated file and then differ, or that all are shorter than what was read. Ask the
user which one is whole, and to move the others to another directory.

The warning `rotated_file_refused` means that a rotated file cannot be imported,
for example because it holds content. The watcher goes on with the other files
and holds the tools that may name a request in this one. Tell the user the stated
reason. Once the file is corrected in place, with its other lines as they were,
the next round reads it.

It has no `--session`, so a file of several sessions is refused. To import at
the end of each session instead, print the hook configuration and review it
before you install it:

```sh
art copilot install-hooks --otel-file "$log" --run "$run" --print
```

The same command without `--print` writes the hook file in the user's Copilot
configuration, or in the repository with `--repo-hook`. Change either only with
the user's permission. The hook names one fixed Run, so remove it or install it
again when the work moves to another Run.
