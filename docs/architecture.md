# Architecture & Data Flow

ART reads private inputs locally and appends redacted evidence to Run
files. Reports project those records into SQLite. Publication selects
reviewed records from disk independently of the cache.

1. [Choose a source](adapters.md) and verify the original record identity.
2. [Check what can be written](architecture/redaction.md#4-redaction-gate-redactionrs) and preserve the
   [local state](architecture/local-state.md#68-local-state-ingest-lock-and-catalog) needed for replay.
3. [Interpret coverage](architecture/coverage.md#32-usage-bounds--parentchild-scopes) before combining
   usage, costs or tool durations.
4. [Match commits](architecture/commits.md#5-deterministic-rebase-sha-backfill-git_syncrs) and
   [review publication](architecture/publication.md#7-publication-publishrs) separately.

The section numbers below match references in code and diagnostics.
See the [command reference](cli-design.md) for invocation and the
[upgrade guide](compatibility.md) for changes to existing data.

## Records and reporting

<a id="1-module-layout"></a><a id="2-core-storage-invariant-jsonl-is-the-sole-source-of-truth"></a>

### [Modules and storage](architecture/storage.md)

Find the crate or module for a change. Separate durable records from the SQLite projection.

<a id="3-deduplication--aggregation-rules"></a><a id="31-cumulative-counter-streams-counterrs--storers"></a><a id="32-usage-bounds--parentchild-scopes"></a><a id="usage-bounds"></a><a id="order-of-merging"></a><a id="coverage-of-the-run-tree"></a><a id="cost-and-api-duration"></a><a id="per-metric-coverage"></a><a id="coverage-precision-checks"></a>

### [Usage bounds and aggregation](architecture/coverage.md)

Combine counters, deltas and nested Run summaries without double counting.

<a id="task-json-selection"></a><a id="run-detail-queries"></a><a id="work-item-distributions"></a><a id="repair-and-retry-links"></a><a id="cohort-comparison"></a>

### [Report projections](architecture/reports.md)

Project task fields, Run details and comparisons from a consistent view of the evidence.

<a id="33-tool-time-accounting"></a><a id="34-model-ids-modelrs"></a><a id="35-read-only-pricelist-cost-recomputation-pricingrs"></a><a id="which-records-are-priced"></a><a id="price-lookup"></a><a id="pricing-of-bounds"></a><a id="cost-basis"></a>

### [Time, identity and cost](architecture/measurements.md)

Follow a tool attempt, resolve a model and apply the reference rate for the request date.

<a id="36-what-a-runs-usage-counts"></a><a id="37-request-membership"></a>

### [Usage and membership](architecture/requests.md)

Identify which requests and tool calls contribute to a Run and where membership is unknown.

## Redaction and commit mapping

<a id="4-redaction-gate-redactionrs"></a>

### [Public record checks](architecture/redaction.md)

Check sensitive fields before a record crosses the publication boundary.

<a id="5-deterministic-rebase-sha-backfill-git_syncrs"></a><a id="replay"></a><a id="unresolved-commits"></a><a id="run-links-across-branch-rebases"></a><a id="commit-links"></a>

### [Commit mapping](architecture/commits.md)

Match original and rebased commits and preserve the reasons for unresolved links.

## Identity and storage

<a id="6-identity-and-write-model-schema-v3"></a><a id="61-principles"></a><a id="root-runtime-declarations"></a><a id="hosted-request-evidence"></a><a id="revert-history-and-measurement-revisions"></a>

### [Execution evidence](architecture/execution.md)

Understand how an observation attaches to an executor and how later evidence revises measurements.
See [hosted backfill receipts](architecture/execution.md#hosted-backfill-receipts)
for the mapping from source lines to existing measurements.

<a id="fixed-members-and-changes"></a><a id="registration-and-continuity"></a><a id="work-analysis"></a>

### [Members and assignments](architecture/members.md)

Resolve membership and distinguish a correction from a new claim.

<a id="outcomes-and-retry-membership"></a><a id="additional-observations"></a><a id="direct-codex-process-observations"></a>

### [Outcomes and retries](architecture/outcomes.md)

Bind an outcome or retry to existing evidence without adding usage.

<a id="62-source-anchor-and-record-identity"></a><a id="identity-encoding"></a><a id="claims"></a><a id="anchor-evidence"></a><a id="rules"></a>

### [Source identity](architecture/identity.md)

Trace a source anchor through its claims, encodings and record identities.

<a id="63-counter-identity-and-attribution"></a><a id="attribution-model"></a><a id="cost-shares"></a><a id="first-growth-of-a-resumed-counter"></a><a id="joint-growth-of-a-work-item"></a><a id="scope"></a>

### [Counter attribution](architecture/counters.md)

Attribute growth after a resume and separate per-Run usage from shared work.

<a id="64-write-and-projection-transactions"></a><a id="65-record-kinds-and-revisions"></a><a id="66-in-place-range-import"></a>

### [Transactions and replay](architecture/transactions.md)

Follow an import through validation, durable writes, projection and replay.

<a id="67-schema-version-and-existing-data"></a><a id="converting-v2-records"></a><a id="collecting-v1-runs-again"></a><a id="records-of-preview-builds"></a><a id="records-of-retired-sources"></a>

### [Record compatibility](architecture/formats.md)

Check which historical inputs remain readable and when an original source is needed.

<a id="68-local-state-ingest-lock-and-catalog"></a><a id="local-draft-receipts"></a><a id="lock-files"></a><a id="catalog"></a><a id="cache-recovery-and-ownership"></a><a id="trust-boundary"></a><a id="git-directory-state"></a>

### [Private state and recovery](architecture/local-state.md)

Locate locks, draft receipts and catalog entries. Preserve ownership across rebuilds.

<a id="69-multi-source-merge"></a><a id="610-acceptance"></a>

### [Multiple sources](architecture/merge.md)

Combine compatible observations while retaining the independent evidence needed for replay.

## Sharing records

<a id="7-publication-publishrs"></a><a id="selection"></a><a id="baseline-checks"></a><a id="one-branch-per-unit"></a><a id="pull-requests-and-credentials"></a>

### [Publication](architecture/publication.md)

Follow selection, baseline validation, branch updates and pull request checks.
