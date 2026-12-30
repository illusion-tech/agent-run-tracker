# Source identity

[Architecture](../architecture.md)

Trace a source anchor through its claims, encodings and record identities.

[6.2 Source Anchor and Record Identity](#62-source-anchor-and-record-identity) ·
[Identity Encoding](#identity-encoding) ·
[Claims](#claims) ·
[Anchor Evidence](#anchor-evidence) ·
[Rules](#rules)

## 6.2 Source Anchor and Record Identity

Every adapter resolves a **source anchor**: the upstream ID of the
conversation, thread or session that the log belongs to. Each record then has a
**record identity** within that anchor.

| Upstream evidence | Record identity |
| --- | --- |
| Native event ID unique within the source | `(source, kind, native_id)` |
| Native ID that one record splits across models | `(source, kind, native_id, model)` |
| No native event ID | `(source, anchor, kind, logical_ordinal)` |

`logical_ordinal` counts records in the upstream log, or is a native step or
ordinal number when the source provides one. Byte offsets and line endings
never enter an identity.

If the log names no anchor, the import requires an explicit `--source-anchor`.
The adapter never substitutes a local file path, a producer ID or a random
value. An explicit value must agree with the upstream ID whenever the log or
its standard location names one.

One anchor can hold several independent executions whose logs each restart
their ordinals, such as Codex CLI `exec resume`. The execution is then part of
the record identity. The source names it, or the import supplies a stable
execution ID; only its digest is published.

The public anchor is `src_` followed by 32 lowercase hex digits, a digest of the
anchor namespace of the source and the upstream ID. The namespace is the
source's own name, unless its grammar names that of another source whose logs
describe the same upstream sessions: `claude_code_otlp` and
`claude_code_session_events` take the namespace of `claude_code_transcript`, so
all three give one session the same anchor. An execution digest is `exe_`
followed by 32 lowercase hex digits. Both are distinct types; a plain upstream
ID cannot take their place.

**One source per anchor.** All records that share a public anchor in the data
repository are of one source. Anchor evidence counts as the source of the
record it names. The writer checks the Run it writes and the other Run files,
and `art validate` the whole data repository. Both report
`anchor_source_conflict`. Two sources that describe one session record one
request under different identities, such as a transcript message ID and an OTel
request ID, so claims cannot catch the overlap. This rule keeps them from
counting one session twice and from filling the gaps of one with the other.

Two records with the same identity are compared on upstream facts only; the
producer is ignored. A missing anchor is compatible with a known one, because
the native IDs already identify the record. Two different anchors conflict.

### Identity Encoding

A record identity is a typed value, and `ingest_event_id` is its one canonical
encoding:

- The encoding starts with the source, followed by `:`-separated segments that
  the grammar of the source defines, such as `<anchor>:<execution>:rec:<n>` for
  Codex CLI or `<anchor>:step:<n>` for Antigravity.
- A segment that carries upstream text, such as a native ID or a model name,
  escapes `%` as `%25` and `:` as `%3A`. A number is written in canonical
  decimal, without sign or leading zeros.
- Decoding is the inverse of encoding. A value that does not decode under the
  grammar of its source, or that does not encode back to the same text, is not
  an identity. The writer and `art validate` reject it; a parse failure is
  never treated as "no violation".
- The anchor inside an identity must equal the provenance anchor of the record.
- A request or tool entity ID is `{run_id}:` followed by the identity of the
  record that describes it. A revision describes the record it revises, so it
  shares the entity ID of that record.
- Anchor evidence is encoded as `anchor_evidence:` followed by the identity it
  corroborates. No source is named `anchor_evidence`, so evidence never shares
  a key with an upstream record.
- The records that ART itself writes for a Run are of source `art_cli`:
  `art_cli:<run>:run_started`, `art_cli:<run>:run_ended`,
  `art_cli:<run>:task:<work item>` and `art_cli:<run>:commit:<oid>`. The work
  item segment is escaped as upstream text, so `gh:illusion-tech/laneflow#1742`
  is written `gh%3Aillusion-tech/laneflow#1742`, and it must name a work item
  (section 6.5).

### Claims

Each record makes **claims** in the whole data repository, derived from its
identity by one function:

- **Record claim.** Every record claims its identity.
- **Message claim.** A per-request delta that names its upstream message also
  claims that source and message. Cumulative readings make no message claim,
  because one message may report several readings.
- **Turn claim.** The usage of one model in one turn (section 6.5) also claims
  the turn, because the records of a turn have one identity per model.

A claim belongs to at most one Run file in the data repository. The writer
checks claims against the other Run files, and `art validate` checks them
across the whole data repository. Two Run files merged from different worktrees
that claim one message therefore fail validation. A message claim may repeat
within one Run file, though each source publishes one request record per
upstream message. So may a turn claim, for the models of the turn.

A Run has one file, in one dataset and month. The writer opens no new Run file
while a file of the same Run exists elsewhere, and `art validate` reports two
files of one Run, whatever records they hold. Both use
`run_recorded_elsewhere`.

A transcript message without a record that states `stop_reason` is a snapshot:
even alone, its values are lower bounds and no exact values ([Claude Code
session transcript](../sources/claude_code_transcript.md)).

Each projected usage row is an upstream request, a turn or a Run usage summary
(section 6.5). A turn counts toward no request count or latency, and a summary
also toward no model statistics.

### Anchor Evidence

A record identified by native IDs may first arrive without an anchor. When a
later import supplies one, the writer appends a `source_anchor_evidence` record
that names the record and its anchor. A third, different anchor is then
rejected, whatever arrived first.

Evidence is a record like any other: it makes its own claim and passes the same
rules. `art validate` requires it to name an existing record of its Run with
the same source, and to agree with any anchor that the record carries.

The projection gives such a record the anchor of its evidence, whichever
arrives first. A record imported without an anchor and imported again with one
therefore joins the records of that anchor.

### Rules

The writer and `art validate` share one rule set.

**Record rules** check one record: event version, redaction, public anchor and
digest formats, identity decoding, anchor agreement between identity,
provenance and counter stream, entity binding, kind-specific requirements such
as an anchor on Desktop usage revisions, a registered harness, and:

- **Cost estimate.** A stated cost is finite and non-negative, and states its
  `cost_basis` (`invalid_cost`).
- **Counter shape.** A cumulative snapshot carries a counter stream key and a
  delta does not. The source of the key equals the provenance source, and its
  `owner_id` equals its anchor (section 6.3).
- **Native binding.** An identity that names a native event ID or message ID
  agrees with the record's `native_event_id` or `native_message_id`. A record
  of a source that identifies records by native event ID uses that ID whenever
  the record carries one. Locating a record by ordinal is allowed only when the
  upstream log gives it no native ID.
- **Retired sources.** A record of a source that ART no longer reads, such as
  `claude_code_stream_json` or `claude_code_otel`, or anchor evidence for one,
  obeys only the rules that every line obeys. The writer refuses new ones
  (`retired_source`, section 6.7).

**Data-repository rules** check records against each other: claim uniqueness,
one source per anchor, evidence targets, revision order, conflicting content
under one identity, and turns. Two usage records of one session-event turn never
hold the same usage (`turn_usage_conflict`): a record of the whole turn is the
only one, and a record of all that the main loop used excludes those by model
([Identity](../sources/claude_code_session_events.md#identity)).

Every rule runs independently and reports a stable code, so one violation never
hides another. A batch that the writer accepts therefore passes `art validate`.

The projection applies the same record rules and rejects a batch that breaks
one, with three exceptions. It skips redaction and harness registration, which
never change a projected value, and the pairing of `cost_usd` with
`cost_basis`, so that historical records stay readable (section 3.5). It reads
usage through one typed view in which a cumulative reading without a stream key
cannot be expressed. Apart from the three exceptions, the writer,
`art validate` and the projection reach the same verdict on every record.
