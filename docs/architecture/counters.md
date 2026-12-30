# Counter attribution

[Architecture](../architecture.md)

Attribute growth after a resume and separate per-Run usage from shared work.

[6.3 Counter Identity and Attribution](#63-counter-identity-and-attribution) ·
[Attribution Model](#attribution-model) ·
[Cost Shares](#cost-shares) ·
[First Growth of a Resumed Counter](#first-growth-of-a-resumed-counter) ·
[Joint Growth of a Work Item](#joint-growth-of-a-work-item) ·
[Scope](#scope)

## 6.3 Counter Identity and Attribution

A cumulative snapshot carries a `CounterStreamKey` without a producer:
`(source, source_anchor, scope, owner_id, metric_name, dimensions_canonical, counter_start_time)`.

- `source_anchor` separates independent counters. Two logs with different
  anchors never share a stream, even when session, model and start time match.
- `owner_id` is the upstream anchor. The Run is attribution only, so one
  upstream counter continues across Runs and worktrees.
- `dimensions_canonical` holds only dimensions that start a new upstream
  counter. A Codex thread keeps one cumulative counter across model and
  reasoning-effort changes, so its key has no model or effort dimension.
- `counter_start_time` is the upstream start of the counter when the source
  reports one. Otherwise it is `"0"`, and the anchor alone separates streams.

The CLI adapter preserves an upstream `missing_initial_baseline` marker.
Projection also detects an unproven origin on ordinary Codex CLI readings,
including legacy snapshots. Both fresh and resumed processes emit
`thread.started`. No ordinary CLI reading attests to a zero origin.
The first observed value bounds the first growth. Later values can
establish differences within the same counter. A verified process meter
applies its own launch and resume evidence.

For v1 whole-Run link validation only, reconstruct the original shares
with the former origin rule and the five projected token fields. Keep
the recorded uncached input field as it stood. Report subtotals use the
current lower bounds. Reconcile live usage in the same read for both
whole Runs and request selections. Only the original projection enters
the link digest. Apply current overlap deductions and provider evidence
to candidates, linked subtotals and retry members. A disputed live
amount stays uncertain even when its original binding was exact.

### Attribution Model

Each token field of an upstream counter only grows. Attribution therefore works
field by field, on the readings that disclose that field, and never compares a
reading as a whole:

1. **Groups.** Readings with the same value form one group. Groups are ordered
   by value.
2. **Growth.** The growth of a group is its value minus the value of the
   previous group. The first group grows by its value when any of its readings
   states that the counter started at zero; a reading that does not say so only
   lacks that evidence and never outweighs it. Otherwise the first growth
   ranges from zero to the first reading. A nonzero range carries the
   diagnostic `missing_initial_baseline`, even if another field later proves
   the growth.
3. **Owner.** The growth goes to the earliest reading of the group by upstream
   time: the end of the request when known, otherwise the recorded time. Other
   readings of the group add zero.
4. **Ties.** The earliest reading is not unique when times are equal or
   unknown. If the candidates belong to different Runs, the growth cannot be
   assigned. One candidate of each Run, the one with the smallest identity,
   reports the field as a range from zero to the growth, and the others add
   zero. All candidates are marked `partial` with `ambiguous_counter_order`.
   Candidates of one Run share the Run of the growth, so the Run total stays
   exact.
5. **Contradicting times.** When a reading is earlier than a reading of a
   smaller value, the groups between the two cannot be ordered. If their
   readings belong to one Run, the Run total stays exact. Otherwise one reading
   of each Run involved reports a range from zero to the growth over those
   groups, and the others add zero. Both cases are marked `partial` with
   `counter_order_conflict`.
6. **Unreadable data.** When part of the data repository cannot be read
   ([Scope](#scope)), readings may be missing anywhere in the stream. Every
   growth is then a range from zero to the growth computed from the readable
   readings, marked `partial` with `external_baseline_unavailable`.
7. **Invalid context.** A context record that breaks a record rule is not used.
   Its stream then follows rule 6, marked `invalid_context_reading`.
8. **Omitted fields.** A reading that omits a field the stream discloses is
   evidence about that field only through its time, as described below.
9. **Cost of the computation.** Each conflict region is computed once and
   looked up per group, so attribution stays near-linear in the readings of a
   stream.

Rule 8 works on windows. The counter grew from one value to the next after the
last reading of the smaller value and no later than the earliest reading of the
larger one. Readings at the same time have no proven order, so both ends of the
window are included.

- The growth belongs to the Runs that may have read the larger value first,
  never to a Run that only reported it later.
- When a reading of any other Run that omits the field may lie in the window,
  it may have seen part of the growth without disclosing it. The growth is then
  a range from zero, and the share of the omitting reading is a range up to the
  growth. Both are marked `partial` with `undisclosed_field_growth`.
- A reading of a value that gained no growth stays exactly zero.
- An omitting reading that may follow the last reading of the largest value may
  have seen growth that no reading discloses, so its share has no upper bound.
- Outside every such window an omitting reading saw no growth, and its share is
  exactly zero.

Omitting readings are indexed by Run and time, so each window visits only the
readings that may lie in it.

A snapshot states what the counter reached when it was read, not when the usage
happened. Coverage therefore never dates a share by its readings: a share and a
summary of its session are alternatives (section 3.2).

Derived fields are never attributed. A counter attributes the fields that its
readings disclose. The projection then closes each share under the semantics of
the source (section 3.2), so an input total that the semantics force follows
from its attributed categories. The proven lower bounds of all shares never add
up to more than the counter reached.

### Cost Shares

A cost reading is attributed in the same way, in whole nanodollars. Each
reading is rounded to the nearest nanodollar, so the difference of two can
exceed what they state by up to one nanodollar. The lower bound of a cost share
gives that nanodollar up, so rounding never raises a lower bound.

In a chain of exact shares of one counter, each ending where the next starts,
the readings inside cancel, and coverage lets the whole chain give up one
nanodollar:

- A share joins the share that ends at the value it starts from only when every
  reading of that value belongs to the same Run. The growth between equal
  readings is then that Run's too, so the errors of the readings inside cancel.
- A share whose predecessor belongs to another Run, or follows a reading that
  only sets a baseline, starts a chain of its own.
- Readings of different Runs that round to the same nanodollar are distinct
  boundaries, and the growth between them may belong to another work item.

The chains are found in one pass over the shares. A stream whose readings state
different cost bases has no cost shares.

### First Growth of a Resumed Counter

For a resumed counter, the first output value bounds its first growth from
above. A reasoning count disclosed at that boundary bounds it from below if the
reasoning group proves that entire prefix for the same Run. The two groups can
have different representative records. Without times, for example, unrelated
log items can move a later reading from ordinal 4 to 10. Its ID then sorts
ahead of ordinal 2, but both readings still state the same cumulative reasoning
count.

Reports reuse the attribution of the full stream, context included, and count
the proven reasoning prefix once, on the first output growth. The reading that
carries that growth may differ from the one that disclosed the prefix. Once the
Run is known, all other shares of the same output value have zero output growth
and therefore zero reasoning growth, even when a reading omits reasoning and
its time. Conflicting disclosures still prevent this deduction.

A prefix that fills the output ceiling proves the exact output. A larger
ceiling leaves a range. The proof is not possible with an absent ceiling,
uncertain ownership, unseen growth, conflicting readings, or a reasoning
increment from another Run or stream. A conflict caused solely by the choice of
the representative is removed for that record, and its other diagnostics stay.
Cached observations, projected shares and version 1 link bindings keep their
original values.

### Joint Growth of a Work Item

A work item can prove the sum of several uncertain shares. For each field, the
proof starts from the groups and growth windows of the full stream, including
context and Runs outside the work item. An exact increment with several
possible owners counts once when the selection includes every candidate; a
later reader of the same value need not be present. A missing baseline still
limits the first increment. A tie alone is resolved this way, but a conflict, a
possible hidden increment or unavailable context is not.

The reports of a work item and its breakdown apply the proof to direct
snapshots that no ancestor summary can cover, and keep the cumulative end point
of each proven increment. A snapshot that discloses both output and reasoning
separates growth through those two values from growth after them. In each
interval the larger of the proven output and reasoning amounts counts, and the
disjoint intervals add up. Without a common boundary the two amounts may
overlap. The same test applies separately to each input subset, because cache
reads and writes may overlap.

For example, after a shared reading of 2 output and 0 reasoning tokens, a
reading of 3 reasoning tokens without output proves at least 5 output tokens in
all. If the first reading already included 1 reasoning token, the lower bound
is 4. If the whole counter grows by 1 while its subset provably grows by 2, the
work item reports `usage_field_conflict` and withholds the affected exact
total. Surplus output in another interval cannot resolve that conflict.

The report keeps the stronger of the interval bound and the original projected
lower bound. Any unresolved growth still prevents an exact sum. A stream
counted jointly contributes its tokens once to the work item. The original Run
shares, model observations, link bindings and `ambiguous_counter_order`
diagnostics stay intact, and the model of a snapshot does not acquire the joint
usage.

The result depends on the set of readings only. Line order, file order, import
order, batch boundaries, database reopening and identity spelling do not change
which candidates the work item includes.

### Scope

Counter identity is scoped to the data repository, while reports are scoped to
one dataset. A projection of one dataset reads the readings of its streams in
the other datasets as **context**. Context readings take part in attribution,
so growth that another dataset saw first is not counted again, but they add no
requests to the report. A dataset without cumulative streams reads nothing
outside itself.

- **Locating.** The catalog (section 6.8) locates the Run files that hold
  readings of the referenced streams, so unrelated Run files are not parsed
  again. A reader's view indexes streams to files once, so locating visits each
  stream once.
- **Classification.** One function of the rule set, `rules::counter_class`,
  decides whether a record is no reading, a reading of a stream, or a suspect
  reading, whose key breaks the counter rules and may belong to any stream. The
  catalog and a direct scan both use it on fully decoded events, so both read
  only readings of the referenced streams and suspect readings. The file of a
  suspect reading is located for every stream. A line that no event decoder
  reads is unreadable in both.
- **Fallback.** When the catalog is missing, not ART's or cannot be read, every
  readable Run file is scanned instead, with the same result.
- **Admission.** Context records pass the same admission as local ones: event
  version and the record rules. Records that fail follow rule 7 above.
- **Unreadable files.** Readable readings are always used. When a directory or
  Run file cannot be read, the report does not fail; its streams follow rule 6
  above.

Why context could not be read or used is part of the projection and is stored
with it, so a reopened cache reports the same gaps.
