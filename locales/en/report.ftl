unknown = unknown
label-metrics = Metrics
label-original-end = Original end
label-measurement = Usage evidence
label-model-sample = Model sample
metric-exact = exact
metric-lower-bound = lower bound
metric-na = not applicable
metric-summary = Requests { $requests }  ·  Tokens { $tokens }  ·  Cost { $cost }  ·  Observed coverage for tool results { $tools }, latency { $latency }, model { $model }
original-end = { $at } ms  ·  { $completeness }  ·  { $reasons }  ·  { $attempts }
compare-original-runs = { $id }  ·  The following coverage and source evidence use the original whole Runs.
model-sample = { $id }  ·  Verified outcomes with a model { $used }/{ $total }  ·  Unattributed { $missing }  ·  Exclusions { $reasons }
label-coverage = Coverage
label-pr-rework = PR rework
label-unregistered-models = Unregistered models
label-register = ! Register
label-models = Models
label-model = Model
label-summary = Summary
label-activity = Activity
label-model-records = Model records
label-tool-calls = Tool calls
label-doctor = Doctor
label-coverage-gaps = Coverage gaps
label-lower-bound-only = Lower bound only
label-open-runs = Runs without an end
label-open = Runs without an end
label-transcript-checks = Transcript checks
label-unresolved-commits = Unresolved commits
label-missing-rework-rounds = Missing rework rounds
label-commits = Commits
label-task = Task
label-tokens = Tokens
label-shared = Shared
label-observed = Observed
label-runs = Runs
label-warnings = Warnings
label-request-results = Request results
label-tool-results = Tool results
label-retries = Retries
outcome-empty = No confirmed results  ·  { $pending } pending  ·  { $unknown } unknown  ·  { $conflicts } conflicting
outcome-sample = Sample
outcome-complete = All requests
outcome-rate = { $basis }  ·  { $numerator }/{ $denominator } succeeded ({ $rate })  ·  { $pending } pending  ·  { $unknown } unknown  ·  { $conflicts } conflicting
outcome-tools = { $attempts } initiated  ·  { $confirmed } confirmed  ·  { $polls } nonterminal polls  ·  { $ok } succeeded  ·  { $failed } failed  ·  { $cancelled } cancelled  ·  { $timeout } timed out  ·  { $incomplete } incomplete  ·  { $pending } pending  ·  { $unknown } unknown  ·  { $conflicts } conflicting
outcome-retries = Request retries { $requests }  ·  Tool retries { $tools }  ·  Run redos { $runs }  ·  Request and Run overlap { $overlap } tokens  ·  Union { $union } tokens
label-requests = Requests
label-records = Records
label-run-api = Run API
label-estimated-cost = Estimated cost
label-cost-basis = Cost basis
label-pricelist = Pricelist
label-pricelist-mismatch = Pricelist mismatch
label-pricing-gaps = Pricing gaps
label-registry = Registry
label-art-pin = ART pin
label-unpriced-models = Unpriced models
label-missing-timestamp = Missing timestamp
label-before-pricelist = Before pricelist
label-missing-rate = Missing rate
label-missing-rates = Missing rates
label-incomplete-usage = Incomplete usage
label-attributed-cost = Attributed cost
label-unattributed-cost = Unattributed cost
label-group-cost = Group cost
label-cost = Cost
label-slice-cost = Slice cost
label-per-accepted-cost = Cost / pass
label-token-detail = Token detail
label-tools = Tools
label-matches = Matches
label-harness = Harness
label-runtime = Runtime
label-reported-model = Provider-reported model
label-agent = Executing agent
label-request-proof = Request coverage
label-configured = Configured
label-requested = Requested
label-provider-reported = Provider report
label-routing-differences = Routing differences
label-usage-conflicts = Usage conflicts
request-proof = { $observed } observed  ·  { $exact } exact  ·  gaps { $gaps }
model-layer = { $model }  ·  { $requests }  ·  { $tokens } tokens
label-declared-runtime = Declared root runtime
label-wall-time = Wall time
label-interval-ms = Interval (ms)
label-shared-tasks = Shared tasks
label-direct-tokens = Direct tokens
label-tree-records = Tree records
label-baseline = Baseline
label-breakdown = Breakdown
label-rework-retry = Rework / retry
label-reported-wall = Reported wall
label-timeline = Timeline
label-timeline-ms = Timeline (ms)
label-overlap-ms = Overlap (ms)
label-conflict = Conflict
label-role = role
label-status = status
label-group = Group
label-of-task = of task
label-wall-ms = Wall ms
label-compare = Compare
label-window = Window
label-limits = Limits
label-evidence = Evidence
label-gaps = Gaps
label-unallocated = Unallocated
label-repair-retry = Repair / retry
label-unknown = Unknown
label-plan = Plan
label-pass-all = Pass/All
label-per-pass = Per pass
label-first = First
label-delivery-p50 = Delivery P50
label-p90 = P90
label-pr-rounds = PR rounds
label-linked = Linked
label-repair = Repair
label-retry = Retry
label-both = Both
label-union = Union
label-unmeasured = Unmeasured
label-links = Links
label-link = Link
label-selected = Selected
label-candidates = Candidates
label-record = Record
qty-run = { $n } { $form ->
    [one] run
   *[other] runs
    }
qty-record = { $n } { $form ->
    [one] record
   *[other] records
    }
qty-work-item = { $n } { $form ->
    [one] work item
   *[other] work items
    }
qty-unique-run = { $n } { $form ->
    [one] unique run
   *[other] unique runs
    }
qty-item = { $n } { $form ->
    [one] item
   *[other] items
    }
qty-snapshot = { $n } { $form ->
    [one] snapshot
   *[other] snapshots
    }
qty-call = { $n } { $form ->
    [one] call
   *[other] calls
    }
qty-attempt = { $n } { $form ->
    [one] attempt
   *[other] attempts
    }
qty-commit = { $n } { $form ->
    [one] commit
   *[other] commits
    }
qty-request = { $n } { $form ->
    [one] request
   *[other] requests
    }
qty-turn-record = { $n } { $form ->
    [one] turn record
   *[other] turn records
    }
qty-summary = { $n } { $form ->
    [one] summary
   *[other] summaries
    }
shown = { $shown }/{ $total } shown
more = { $label }  add --json after art (omit --pretty if set)
details = → Full details
no-runs = no runs in this selection
failures = { $n } failed or cancelled
complete = { $n } / { $total } complete  ·  { $failures }
complete-lower-bound = { $n } / { $total } complete  ·  { $bound } lower bound only  ·  { $failures }
no-pr = no synced PRs
rounds = { $zero } zero rounds  ·  { $reworked } reworked  ·  { $unknown } unknown  ·  { $rounds } observed rounds
once = each run counted once
with-snapshots = { $count }  (may include snapshots)
unresolved = ! { $run }  ·  commit { $oid }{ $newline }  └─ PR { $pr }  ·  reason { $reason }
rewrite-candidate = { "     " }Candidate PR { $pr }  ·  first { $first }  ·  final { $last }  ·  whole chain { $verdict }
rewrite-verified = verified
rewrite-projection = { "  " }·  link blocked by { $reason }
no-rounds = ! { $pr }  ·  { $task }  ·  rounds unknown
shared-usage = { $n }  ·  whole per task, once globally
observed = { $i } input tokens  ·  { $o } output tokens
warnings-shown = { $shown }   ·   warnings { $notice }
record-count = { $single } single-request  ·  { $snapshots }  ·  { $turns }  ·  { $summaries } run-level
api-duration = { $exact } ms total  ·  { $observed } ms observed
cost-estimate = { $exact } USD total  ·  { $observed } USD observed
cache-tokens = cache read { $read } / write { $write }, reasoning { $reasoning }
tool-duration = { $calls }  ·  { $attempts }  ·  { $cumulative } ms cumulative
active-union = { $active } ms active union
uncertain = UNCERTAIN
known = known
in-out = { $input } in / { $output } out
total = { $total } total{ $suffix }
shared-run = shared
without-commit = { $runs } without commits
request-total = { $observed } observed  ·  { $count } total  ·  per-request latency { $latency }
matches = { $matches }/{ $total } runs
no-matches = No matching runs.
no-models = unknown  ·  no records
unknown-model = unknown by model
token-total = total
token-input = input
token-output = output
token-uncached = uncached
token-cache-read = cache read
token-cache-write = cache write
token-reasoning = reasoning
no-rework = costs unknown  ·  no repair or retry links in Run details
wall-clock = { $wall } ms  ·  { $records }/{ $runs } runs  ·  clock { $clock }
no-timeline = unknown  ·  { $reason }
wall-union = { $union } union  ·  { $span } span  ·  { $gap } gap
wall-parallel = { $parallel } parallel  ·  { $extra } extra coverage
attributed = { $a } attributed  ·  { $u } unattributed{ $note }
compare-evidence = direct token slices can overlap  ·  first = passed / known independent decisions
check-links = tokens unknown  ·  check link status with art report links <TASK_ID>
no-links = tokens unknown  ·  no repair or retry links in Run details
subtotals = subtotals only  ·  task totals unchanged
linked-subtotal = { $tokens } tokens  ·  { $wall } ms cumulative  ·  { $interval } ms interval union
unmeasured = { $count } links  ·  { $stale } stale
no-evidence = no_evidence
runs-state = { $total } total  ·  { $shared } shared  ·  { $unlinked } without commits  ·  { $failed } failed or cancelled
incomparable = incomparable
none = none
window = [{ $start }, { $end })  ·  cutoff { $cutoff } ms
compare-state = { $abandoned } abandoned · { $open } open · { $unknown } unknown · { $unsubmitted } not submitted · { $first } first unknown
compare-items = { $timed } timed · { $with } tasks with Runs · { $included } Runs included · { $known } PRs with rounds
compare-failed = failed/cancelled { $failed } · abandoned only { $abandoned } · no-commit reviews { $review }
unassigned = unassigned
warning-baseline = A cumulative stream lacks its starting value. The lower bound includes only proven growth. The total may be unknown.
warning-truncated = Only some API timing alternatives were compared. The observed lower bound may be low and the total is unknown.
warning-zero = No per-request records were observed. The request count and individual latencies are unknown.
warning-partial = Run { $id } may overlap descendants. Totals are unknown. The observed value uses the greater lower bound.
warning-bounds = Run { $id } falls below the proven lower bound ({ $fields }). These totals are unknown.
warning-counter-conflict = A counter increment conflicts with its component counts. Exact totals are unknown for { $fields }.
warning-retired = Run { $id } excludes { $count } records from retired source { $source }. Run and tree totals are unknown. Reimport from the original transcript.
conflict-time = run_id={ $id } reported_ms={ $reported } interval_ms={ $interval }
compare-gaps = id={ $id } { $gaps }
pool-usage = pool={ $pool } runs={ $runs } tokens={ $tokens } included_in_all={ $included }
link-review = github_review:{ $id } pr={ $pr } round={ $round }
link-independent = independent_review:{ $id } review_run={ $run }
link-prev = previous_run={ $id }
link-cost = { $tokens } tokens  ·  { $wall } ms
link-details = id={ $id } kind={ $kind } status={ $status } run={ $run } scope={ $scope } requests={ $requests } source={ $source }{ $prev } verdict={ $verdict }{ $cost }
candidate-count = records={ $count }
candidate-ref = ref={ $value }
candidate-reason = reason={ $value }
candidate-record = { $tokens } tokens model={ $model } { $key }
cost-mixed = mixed bases (never summed directly)
cost-basis-line = { $basis }{ $versions }
pricelist-model-line = { $model } @ { $date } ({ $tier })  ·  checked { $checked }  ·  registry { $registry }
label-member-work = Member work
label-member = Member
label-member-gaps = Member gaps
member-summary = { $tasks }  ·  { $assigned } tokens  ·  { $shared } shared  ·  { $pooled } pending allocation  ·  { $unassigned } unassigned  ·  Tool attempts { $attempts }
member-detail = Stored by { $owner }  ·  Agent { $actor }  ·  { $usage } tokens  ·  { $state }  ·  { $key }
member-gaps = Pending allocation { $pending }  ·  Unknown agent { $unknown }  ·  Outside member scope { $other }
member-included = Included
member-outside = Excluded
label-output = Output
label-handoff = Handoff
label-output-gaps = Output gaps
label-plan-coverage = Plan evidence
label-agent-phase = Agent phase
label-scenario = Hypothetical
work-link = { $from } → { $to }  ·  { $task }
work-output = { $task }  ·  { $agents }  ·  Delivery { $delivery }  ·  Adoption { $adoption }  ·  Review { $review }  ·  Independent { $independent }  ·  Self-checks { $checks }
work-gaps = Missing delivery { $delivery }  ·  Adoption unknown { $adoption }  ·  Independent review unknown { $review }  ·  Conflicting { $conflicts }  ·  Detached { $detached }
work-plan = { $dimension }  ·  Known { $known }/{ $all }  ·  Deviations { $deviations }  ·  Conflicts { $conflicts }
work-stage = { $actor }  ·  { $stage }  ·  { $tokens } tokens  ·  Requests { $requests }  ·  Tool attempts { $attempts }
work-scenario = { $layer }  ·  { $usd } USD  ·  Estimate only, do not add
work-delivered = delivered
work-not_delivered = not delivered
work-adopted = adopted
work-not_adopted = not adopted
work-partial = partial
work-unknown = unknown
work-conflicting = conflicting
work-pass = passed
work-changes = changes requested

label-registration-ms = Registered ms
label-observations-ms = Observed ms
label-work-bounds-ms = Work span ms
label-tool-active-ms = Tool busy ms
label-predecessor = Predecessor
label-backfill = Backfill rows
label-run-diagnostic = Diagnostic
run-unverified-backfill-usage = Some imported records are not verified against the registered backfill interval.
run-incomparable-source-times = No common clock for the sample.
run-all-observed-requests-before-registration = All observed requests preceded registration.
run-base-matches-output = The base commit is also a linked output. Verify its provenance.
