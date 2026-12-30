# Copilot collection

[Command reference](../cli-design.md)

Set up local collection and reconcile the journal with the OpenTelemetry file.

## Copilot sources

Copilot has two readers. The OTel reader writes the accounting facts. The
journal reader only checks a session journal against an existing OTel import.
No Copilot command infers the Run from the active pointer: each one takes an
explicit `--run`.

| Command | Purpose |
| --- | --- |
| `art ingest copilot-otel --file <OTEL_JSONL> --run <RUN_ID> [--session <ID>] [--producer-id <ID>] [--year-month <YYYY-MM>] [--expect-selection <SELECTION>]` | Imports one source session of an [OTel file](../sources/copilot_otel.md). |
| `art ingest copilot-session --file <EVENTS_JSONL> --run <RUN_ID> [--year-month <YYYY-MM>]` | Checks a [session journal](../sources/copilot_session_journal.md) against the import and writes no event. |
| `art copilot watch --file <OTEL_JSONL> --run <RUN_ID> [--producer-id <ID>] [--year-month <YYYY-MM>] [--interval-ms <MS>] [--once] [--hook]` | Follows a growing OTel file and imports what is finished. |
| `art copilot install-hooks --otel-file <OTEL_JSONL> --run <RUN_ID> [--year-month <YYYY-MM>] [--event <EVENT>]... [--repo-hook] [--output <PATH>] [--force] [--print]` | Writes a hook file that runs one round of the watcher when an event fires. |

**Import.** `copilot-otel` imports one complete source session. It claims one
root `invoke_agent` unit per trace and writes the primary registration, the
requests and the tools of the session atomically. The Copilot App appends every
session to one file. `--session` selects one `gen_ai.conversation.id` from such
a file; without it a file of several sessions is rejected.

**Preview.** Standalone `art ingest inspect copilot-otel` and
`art ingest inspect copilot-session` report the counts of the file in
`phase0_copilot_otel` and `phase0_copilot_session`. They build no events, so
`events`, `requests` and `tools` are 0, and they reject the range options and
`--finalize` with exit code `2`. A [target-bound OTel preview](preview.md#confirm-a-direct-import)
also builds the import events. Repeat any `--session` on both commands.
Check the selected records separately from the file diagnostics.

**Journal.** `copilot-session` rejects a journal call that the import does not
hold. Its JSON reports `dry_run: true`, `events_written: 0` and
`reconciliation`.

**Watcher.** `copilot watch` runs a round every `--interval-ms` milliseconds, by
default 1000. The value must be above 0 unless `--once` or `--hook` limits the
command to one round. `--hook` reads the event JSON from stdin and imports the
session that the event names. The cursor stops at the earliest pending span, so
an invocation whose root span has not been exported yet is not skipped. A round
that finds nothing to import exits with code `0`, also while no file has the
watched name after a rename. A tool waits while the request it names has not
finished or may be in an archive that cannot be read now.

Rounds that share a file are serialized by a lock. A round waits for it up to 30
seconds and releases it before the pause between rounds. The private state in
`<data-repo>/.art/copilot-watch/` can be deleted: the published records and
claims are the authority.
[Following a growing file](../sources/copilot_otel.md#following-a-growing-file)
states what the state holds, how rotated files and hook events are handled, and
the error codes.

**Hook file.** `copilot install-hooks` registers one round at `sessionEnd`, or
at each `--event`; an unknown event exits with code `2`. It writes to the first
of these paths that applies:

1. `--output <PATH>`.
2. With `--repo-hook`, `.github/hooks/art-copilot.json` in the current
   directory. Copilot runs it only after the folder is trusted.
3. `$COPILOT_HOME/hooks/art-copilot.json`, or
   `~/.copilot/hooks/art-copilot.json` when `COPILOT_HOME` is not set.

An existing file is refused with exit code `2` unless `--force` is given.
`--print` prints the JSON and writes nothing. The hook runs
`art copilot watch ... --hook` with a timeout of 60 seconds, as a Bash and a
PowerShell command. It names the data repository and repository key only when
you pass `--data-repo` and `--repo`; otherwise they are resolved when the hook
runs. The file holds local paths, so do not publish it.
