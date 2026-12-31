# Preflight and command discovery

[Command reference](../cli-design.md)

Check where a command would act. Read the decision and prerequisites even when the command succeeds.

[Workflow preflight](#workflow-preflight) ·
[Reading the checks](#reading-the-checks) ·
[Offline command description](#offline-command-description) ·
[Applying constraints](#applying-constraints)

## Workflow preflight

Run in the business worktree. Supply an existing, approved local data root,
the dataset key, one work item and the actual harness. Supply the runtime for
T3. Omit an unknown direct runtime. To check a prior receipt, append
`--expect-run "$run"` and optionally `--year-month "$month"`. The month
requires the ID. Both constrain the active pointer. Neither selects a file
or a deferred Run. Use the original storage month even after a month change.

```sh
art --json --data-repo "$data" --repo demo preflight \
  --task 'gh:example/demo#203' --harness openai/codex/desktop --runtime openai/codex
```

With `--json`, exit 0 emits one object with `ok: true` and
`preflight_schema_version: 1`, **including decisions to stop**. Read
`decision`, `reasons` (primary first) and `actions[].kind` with
`actions[].requires`. Stop automation on unknown versions, decisions or
requirements. Invalid arguments exit 2. Internal failures exit 1. Both use
the [JSON diagnostic](diagnostics.md#json-streams-and-failures) on stderr.

| Decision | Primary reason | What to verify |
| --- | --- | --- |
| `start` | `worktree_idle` | Check tracking consent and the intended source before starting once. |
| `verify_owner` | `ownership_unverified`, `identity_unverified` or `run_without_work_item` | Reconcile the original receipt, session and assignment. Never copy the current ID as proof of ownership. |
| `resume_candidate` | `session_continuity_required` | The receipt, task, harness and declared runtime agree. Independently verify continuity and role before resuming. |
| `occupied` | `task_not_linked` or `executor_mismatch` | Leave the pointer in place. Use another worktree for independent work. |
| `review_cleanup` | `ended_pending_cleanup` | Recheck ownership and the unique matching end before `run clear-ended`. |
| `review_handoff` | `handoff_pending` | A prepared ticket has the expected shape and binding. Check the original evidence and release with `run handoff`. |
| `review_deferred` | `deferred_pending` | The worktree is idle with earlier matching receipts. Verify each original Run and source access before `run finalize`. |
| `stop` | A conflict, missing evidence or failed prerequisite | Resolve the reported issue and repeat the check. Never remove a lock or pointer to force a start. |

Review decisions describe existing work. Additional reasons such as
`pin_review_required` still need resolution. A preflight never reserves a
worktree or authorizes a write. Repeat [the ID check at write time](worktrees.md#guard-a-write-to-the-active-run).
Use `run readiness` for the separate question of how to end a specific Run.

### Reading the checks

`checks` gives each check one of `passed`, `failed` (known contradiction),
`unavailable` (insufficient evidence), `not_checked` (skipped) or
`not_applicable`. A skipped object is `null`. An empty list represents a
completed query with no matches.

- `harness`, `runtime` and `capabilities` use the embedded registries and
  readers, independently of the worktree. See `registry_version`,
  `art_version` and `capabilities.sources` for the reader, adapter, runtime
  and `inspect_only` flag. A registered pair may be unsupported.
  `input_checked` is always false. Missing runtime evidence prevents a
  continuation recommendation. Use `ingest capabilities` for workflow details.
- `worktree` and `pointer_binding` come first for local state. ART compares
  the pointer with the canonical explicit root and dataset without following
  the pointer to another data root. `target_conflict` leaves config,
  declaration, pin and Run reads unchecked. A missing Git worktree,
  unreadable pointer, absent expected Run or different ID/month stops the
  check (`worktree_unavailable`, `pointer_unverified`, `no_active_run`,
  `active_run_mismatch`). The report omits private paths and foreign Run IDs.
  A matching pointer with a local draft receipt gives `stop` and
  `draft_pending` before the task check, even if a resume already wrote
  its first link. Follow [draft recovery](runs.md#local-drafts).
- `config` checks whether writers could load the config. Missing config is
  fine. `dataset` and `work_item` check the working copy of
  `data/v1/datasets.json`. `target` reports the selected key, task and
  declared repository. An empty declared dataset can pass. A missing
  declaration or key gives `dataset_undeclared`, an invalid declaration
  gives `invalid_datasets` and an unrelated task gives `work_item_elsewhere`.
- `pin` reads the locally available remote default revision of the data
  checkout. `art_pin` reports the remote, revision, local build, pinned
  release, `version_match`, `status` and `reason`. Even a true version
  match can have unconfirmed provenance. Only `matched` passes.
  `absent` (no remote or no file) is inapplicable. A standalone directory
  never inherits a parent checkout's pin. `unconfirmed` (including a
  missing object or remote HEAD), `invalid` and `mismatched` require review.
  No fetch occurs, including lazy object downloads. Freshness is unknown.
- `record` checks the whole active file against the saved opening,
  declared runtime and terminal evidence. `pointer` gives the state, bound
  ID and month, task membership and optional receipt match. Shared Runs may
  contain other tasks. A missing or damaged file yields `record_unavailable`
  or `record_unverified`. Partial task lists never select a workflow.
- `deferred` checks local receipts separately. `deferred.matches` lists
  matching IDs, months and states in this destination, including earlier
  deferrals alongside a live Run. ART never opens a deferred input log.
  Unreadable evidence (`deferred_unverified`) or a receipt for the active
  ID (`deferred_pointer_overlap`) stops selection.

ART takes no lock and writes no config, pointer, record or cache. It
rechecks the binding and evidence before recommending a workflow.
On `lock_observed` or `run_changed_during_check`, wait and check again.
Any result can become stale immediately.

## Offline command description

Give the command path as separate words, without option values. Omit the
path for the root. Without `--json`, this prints the selected help in the
display language.

```sh
art --json describe
art --json describe run
art --json describe run end
art --json describe publish
```

Description runs before configuration or repository discovery. It needs no
Git, credentials, logs, network or data directory. An unknown path exits
with code `2` and diagnostic `unknown_command`. The description reflects the
installed binary, even if a different release wrote the data.

- `schema_version: 1` versions this interface independently of `art_version`,
  the diagnostic version and the event schema. `path` and `subcommands` let
  a caller walk the command tree. Help is available separately via `--help`.
- `arguments` and `groups` come from the built clap parser. Refer to arguments
  by `id` in relationships and use `long`, `short` or the one-based `position`
  to construct a command. Check the root and intermediate levels for options
  scoped to those levels. For a `global` option, `scope` is the command path
  where the option first becomes available. It remains available on every
  descendant. For instance, `--json` has scope `[]` and can precede the
  entire command. `--pretty` and `--compact` have scope `["report"]` and
  must follow `report`. The root also accepts `--minify` for a report.
  Supply it once across the entire command. For `init`, `--repo` can precede
  the command, but the required `--data-repo` must follow it.
  Each argument describes its type, arity per occurrence
  (null maximum means unbounded), repetition, defaults and enumerated `values`.
  An empty enumeration leaves the value to the parser and domain checks.
  For multi-value arguments, `value_names` lists the roles in order when
  supplied by the parser. Each `ingest t3 --source` takes a name and a path.
  `value_delimiter` separates items within one argument. `minimum` is inclusive.
- Apply `required`, `required_unless_present`, `conflicts_with`, `requires`
  and group membership together. A required group needs at least one member,
  and `multiple: false` allows at most one. With
  `requires_policy: "transitive_except_conflicting"`, dependencies include
  transitive requirements. An explicitly supplied conflicting argument can
  excuse a missing dependency. `only_for` and `constraints` describe additional
  dispatch rules. The command still checks actual inputs, ownership and state.
- Leaves include `result.format` and a non-exhaustive map of common
  `result.fields`. Add the `fields` of **every** matching `result.variants`
  entry. For an array these are row fields. For example, the two modes of
  `copilot install-hooks` have no common fields. With `--print`, expect
  `hooks` and `version`. With `selected_by`, build the projection from the
  named argument as in [task field selection](reports.md#select-task-fields). See the
  command sections for nested and optional data. Check `result.optional_fields`
  when present. An `ingest inspect` preview can return a `selection` for a
  specific destination. Passing it to a direct importer does not by itself
  select hosted mode. A successful confirmation echoes the selection.
  `diagnostic` and `streams` describe the [process contract](diagnostics.md#5-exit-code-contract).
- `effects.reads` and `effects.writes` list possible resources.
  `effects.network` is `none`, `read` or `read_write`. These are the maximum
  effects of running the described command. Generating the description
  never checks the repository. Apply `writes_if` and replace only the fields
  supplied by a matching `dry_run`, `plan`, `without_base`, `without_oid` or `without_db`
  override. For example, `without_db` applies when neither `--db` nor the
  configuration selects a cache file. Reports then keep their cache in
  `local_state`.
  For `ingest t3 --pages --plan`, only source inputs are read. Planning
  requires no repository and returns no Run ID or selection. Preview with
  Run IDs omits `--expect-selection` and writes no records. A publication
  preview can read the network. A real publication may update a branch, a
  pull request and auto-merge. Capabilities grant no permission to use them.
  `local_state` includes draft receipts, pending and deferred records,
  transaction locks, the local claims cache and the default cache of reports. Both `sync pr` and a non-preview `sync links`
  can create local lock files even when the operation fails. `links` names
  the per-task link records written by `sync links`.
  `sources` includes input files such as the cohort of `report compare`.
  `git` includes reading refs such as the current HEAD for `run link-commit`
  and `run handoff`.

In a partial clone, Git can fetch a missing object from a promisor remote
and store it locally. A command that permits this declares `network: read`
and lists `git_objects` in `writes`, even if a complete clone needs no
transfer. An offline caller must account for both effects.

| Command | What can trigger a Git object read |
| --- | --- |
| `sync pr` | Reading commit ranges, computing patch IDs and replaying a landing. Rewrite verification itself uses local objects only. |
| `validate --base <REV>` | Reading the baseline commit, trees and records. Plain `validate` uses `without_base` and stays offline. |
| `run start`, `report doctor` | Reading the release pin at the last fetched remote HEAD. This does not move that ref. The doctor check can write Git objects even under `without_db`. |
| `run link-commit --oid <OID>` | Resolving an explicit OID in the Run's checkout, even if the object turns out to be a non-commit. The default HEAD lookup uses `without_oid` and stays offline. |

`publish --dry-run` queries the remote refs but uses only local objects
for the comparison. Its network access is `read` and its write list is empty.

### Applying constraints

Apply all rules whose conditions hold. Conditions in a rule are cumulative.
Presence refers to explicit arguments. Compare values after parsing, including
defaults. For example, `--interval-ms 0` requires `--once` or `--hook`.

| Key | How to apply it |
| --- | --- |
| `if_present`, `if_absent` | Test whether the caller supplied the named argument. |
| `if_any_present`, `if_none_present` | Test a list of argument IDs for any or no supplied arguments. |
| `if_files_changed: true` | For publication, apply the rule if any preview file has a status other than `unchanged`. Confirm the preview with its top-level `selection`. |
| `if_value` | Match each argument to the specified value, such as the adapter of `ingest inspect`. |
| `if_contains` | Match an item in a list. For `gap_reason`, split on commas and trim each item. |
| `forbidden_values` | Reject any listed value for the named argument. Apply the same item splitting and trimming as for `if_contains`. |
| `requires_explicit`, `requires_any` | Supply all or at least one of the listed arguments, respectively. |
| `requires_value`, `conflicts_with` | Match the required values or omit every conflicting argument, respectively. |
| `unique_values` | Supply each value of the named argument at most once. |
| `exclusive_values`, `requires_exactly_one` | Select at most one or exactly one member of the given set for each named argument. |

For example, `run defer` excludes `uncollected_tail` anywhere in the gap
list. For T3 proofs, `ingest inspect --evidence-file` accepts `codex` with
`openai/codex` or `antigravity` with `google/antigravity`. Use `ingest t3`
for T3 Claude Code activity. A T3 Codex proof also rules out `--execution-id`
and requires the default counter start. The direct Codex CLI meter uses
`--primary-source codex_cli_jsonl` or `--primary-source codex_desktop_jsonl`.
An unknown meter still returns `invalid_codex_meter` during execution.
