# Multiple sources

[Architecture](../architecture.md)

Combine compatible observations while retaining the independent evidence needed for replay.

## 6.9 Multi-source Merge

Some harnesses expose the same session through several readers. Copilot has an
OTel trace stream and a persisted event journal. Each reader is an
**observation channel**, never an accounting source of its own. A channel
produces whitelisted evidence. One canonical merge turns that evidence into at
most one counted request, one counted tool and one Run ownership.

A **primary meter** is the channel whose records become the counted facts of a
session. A **key scheme** is how that meter derives a call identity, such as a
response ID or a trace and span pair. The scheme is fixed with the meter, and a
generation that changes it needs a new registration.

- **One accounting source.** Every counted fact of one session anchor uses one
  canonical accounting source. A channel name is evidence metadata and never
  changes the anchor namespace, so it cannot bypass the rule of one source per
  anchor.
- **Registration.** The first canonical fact registers the primary meter and
  key scheme of the session atomically, in the same transaction. Every later
  Run, worktree and overlapping range reuses that registration. A second meter
  yields `copilot_primary_conflict`, and a different key scheme
  `copilot_primary_key_conflict`. A session never switches its primary meter.
- **Stable keys.** A published canonical call key never changes. A strong ID
  that arrives later becomes an alias, never a new entity, and a replay of the
  old key still resolves to the same request.
- **Secondary channels.** A secondary channel may corroborate a fact, detect a
  conflict, fill an unknown field through field evidence, and report a missing
  or late call. It never adds a request count, a usage delta or a second claim.
- **Joins.** A join across channels uses only a strong association that the
  generation proves, such as a matching `apiCallId` or a verified accounting
  mapping. An interaction ID, a message or event ID, a time, a model or a token
  tuple may rank candidates but never proves that two records are one call.

**Field refinement** merges immutable field evidence, not a local revision
counter. Each piece of evidence carries a stable ID, a field semantic, a value
or bound and whether the value is known. Two worktrees may write compatible
evidence independently, and the projection joins it deterministically. Only
field evidence can turn a `null` into a value. The merge never rewrites a
history line, never creates a second request under another key, and never
treats a private cursor as the only ledger.

The merge narrows bounds and never overwrites a value:

| Existing | New evidence | Result |
| --- | --- | --- |
| unknown | unknown | unknown |
| unknown | lower bound `>=N` | lower bound `>=N` |
| `>=N` | `>=M` with `M > N` | lower bound `>=M` |
| `>=N` | exact `M >= N` | exact `M` |
| exact `N` | `>=M <= N` | exact `N` |
| exact `N` | `>=M > N` | conflict |
| exact `N` | exact `M != N` | conflict |
| same value | same value | corroboration |

In the projection, a conflict withdraws the exact value of the field, keeps the
larger lower bound and marks the request with `usage_field_conflict`, whatever
the order in which the evidence arrived.

Different semantic fields merge separately even when their numbers match, so a
requested model and a resolved model that differ are legal.

A whole batch is rejected, or a stable public conflict is recorded, when:

- the same native ID carries incompatible constraints for one semantic field;
- a tool ID changes state;
- an overlapping range disagrees on a usage delta;
- a shutdown aggregate is smaller than the admitted deltas;
- another Run already owns the request;
- a one-to-one alias connects several calls;
- a session tries to register a second primary meter or key scheme.

The per-source identity grammar, the record keys and the evidence that each
reader contributes are on the source pages
([`copilot_otel`](../sources/copilot_otel.md),
[`copilot_session_journal`](../sources/copilot_session_journal.md)).

## 6.10 Acceptance

The model holds when all of these are true:

- Importing one log once, after each append, in disjoint ranges, or from a copy
  on another path or machine yields the same report. Request counts in JSONL
  equal those in SQLite.
- For sources with native IDs, importing a head-truncated copy, or importing
  under another producer, never double-counts. Different content under one
  identity is a conflict.
- Two independent logs count separately, even with the same session and model.
- Rebuild results are independent of line order, batch boundaries and database
  reopening.
- A Run that holds only records of a retired source reports its usage as
  missing. Once the original transcript is collected into it, it reports each
  request and tool once. A retired record in another dataset changes no report
  (`tests/retired.rs`).
