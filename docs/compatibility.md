# Compatibility

ART only moves forward. When a release changes a format, a schema or an
identifier, users and data repositories migrate or rebuild; ART adds no
compatibility layer for earlier releases. Published records keep their meaning
through every change.

## Releases may break

A release may change the record schema, the CLI, the SQLite layouts and the
identifiers. The "Upgrading" part of its [changelog](../CHANGELOG.md) section
states what changes and how data moves forward. There is no downgrade path: once
a data repository has moved to a format, an older ART is not expected to read it.

## Upgrades move forward

The derived SQLite cache is disposable: ART rebuilds it from the JSONL source of
truth (`art sync rebuild`), so a new cache layout costs a rebuild and nothing
else. Where a change needs more than a rebuild, the release notes of that version
state the steps. No release has to read or write the format of the release before
it.

## The pinned release is checked, not enforced

A data repository [pins the release](cli-design.md#pinned-release) that its CI
validates with. `art report doctor`, `art run start` and `art publish` report a
build that differs from the pin, and run anyway: CI still checks what is
published, and refusing would only leave finished records on the local disk.
Moving the pin to a new release is a change to the data repository, reviewed like
any other.

## Harness formats are read at their named generations

An adapter reads the engine range that its source page names. It refuses anything
else with an explicit diagnostic instead of guessing: an older OpenCode store, for
example, fails as `unsupported_opencode_generation`. A source that ART no longer
writes fails as a retired source. When a harness changes its store or its exports,
a new adapter version supports the new generation. Harness versions older than the
supported range stay unsupported.

## Published records keep their meaning

PR records without `commit_rewrites` retain the direct and short-OID
matching rules. An explicit [branch rebase chain](architecture.md#run-links-across-branch-rebases)
adds evidence to the PR record only. Original Run JSONL stays byte-for-byte
unchanged. Older readers can miss these resolutions and older validators
can reject the new PR field. Upgrade readers and validators before publishing
such records. Use a client that understands the field for subsequent syncs.
For the same landing, resync retains verified chains and their keep-base
decisions, including when the local checkout lacks a Run or has competing
PR mappings. A stored Git failure can be omitted. Use `--drop-rewrite` only
to correct a verified chain recorded on the wrong PR. If new evidence
contradicts a retained chain, the stored PR file stays unchanged.

Reports can refine coverage without changing a stored reading. For example,
[Codex CLI counters](sources/codex_cli_jsonl.md#context-compaction) retain
their observed increments and v1 link bindings, while their Run totals now
reflect the risk of omitted remote compactions. Rebuilding a Desktop Run uses
only its published records. A compaction marker and unrecorded growth in the
original rollout cannot be recovered from those records alone. New imports
persist `missing_compaction_response` on the existing Desktop usage revision,
including when it carries no usage. Older readers may omit that gap. Use a
reader that recognizes it to assess complete totals and request counts.

The Run files of a data repository are append-only: a record is never rewritten,
and `art validate --base` refuses a change that would rewrite one. When a release
retires a format, its published records stay as they are. ART still reads a record
of a retired source as what it is, and marks the usage of its Run as missing.
