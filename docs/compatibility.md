# Compatibility

ART keeps no compatibility with its historical versions. It migrates and
upgrades forward only: when a release changes a format, a schema or an
identifier, the path is a migration or a rebuild, never a compatibility
layer for what came before. Users and data repositories follow the newest
release; ART does not carry old versions alongside it.

## Releases may break

A release may change the record schema, the CLI, the SQLite layouts and
the identifiers. What each release reads and writes, and how its data
moves forward, is stated in the upgrading notes of its changelog section.
There is no downgrade path: once a data repository has moved to a format,
an older ART is not expected to read it.

## Upgrades move forward

An upgrade is a migration or a rebuild, not a dual life for old and new
formats. The derived SQLite cache is disposable by design: it is rebuilt
from the JSONL source of truth (`art sync rebuild`), so a layout change
costs a rebuild and nothing else. Where a change needs more than a
rebuild, the release notes of the version that made it state the steps.
No release is asked to keep reading or writing the format of the release
before it.

## The pinned release is checked, not enforced

A data repository pins the release that its CI checks with
([Pinned release](cli-design.md#pinned-release)). `art report doctor`,
`art run start` and `art publish` report a build that differs from it and
run anyway. CI checks published files with the pinned release, and
records cannot be rewritten once written, so a refused publication would
only keep them on the local disk. Moving the pin to a new release is a
change to the data repository, reviewed like any other.

## Harness formats are read at their named generations

An adapter reads the engine range its source page names and refuses what
is outside it with an explicit diagnostic — an older store generation
fails as `unsupported_opencode_generation` rather than being read on a
guess — and a source ART stopped writing fails as a retired source. When
a harness changes its store or its exports, support arrives as a new
adapter version against the new generation, not as silent drift across
generations. A harness version from before the supported range stays
outside it.

## Published records keep their meaning

"Forward only" governs the tooling and the formats, never the meaning of
records already published. A data repository's Run files are append-only:
a record is never rewritten, and a change that would rewrite one is
refused (`art validate --base`). Formats a release retires keep their
meaning where they sit: a record of a retired source stays read as what
it is, and marks its Run's usage as missing.
