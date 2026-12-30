# ART documentation

ART connects a work item to its Runs, commits and evidence. A **Run** is
one executor's part of the work. A **dataset** groups records for a project
in a separate **data repository**. You can inspect existing records without
creating a Run or opening a private session.

## Use ART

| Goal | Start here | Check before continuing |
| --- | --- | --- |
| Try a report | [Public example](../README.md#try-it) · [中文示例](../README.zh-CN.md#试用示例) | Check the source snapshot and release. |
| Record a task | [First Run](../README.md#use-it-in-your-project) · [Reader index](adapters.md#sources) | Confirm authorization and the destination. |
| Interpret a result | [Reports](cli/reports.md) · [Coverage](cli/coverage.md) · [Comparisons](cli/compare.md) | An observed subtotal can accompany an unknown total. |
| Share records | [Validation](cli/setup.md#validation) · [Publication](cli/publish.md) | Review every changed file, destination and merge option. |
| Upgrade a team | [Upgrade sequence](compatibility.md#upgrades-move-forward) · [Release notes](../CHANGELOG.md) | Upgrade readers before sharing new record types. |

## Automate a workflow

Start with the [portable Skill](../skills/agent-run-tracker/SKILL.md).
It includes instructions for choosing a reader, getting permission and
recovering a failed operation. Use the [command reference](cli-design.md)
for exact fields, constraints and failure modes.

| Stage | Evidence to keep locally | Next decision |
| --- | --- | --- |
| [Preflight](cli/preflight.md) | Verified target, task, harness and runtime | Start, verify a possible continuation or stop. |
| [Register](cli/runs.md) | Run ID and storage month from the receipt | Guard writes to the active Run. |
| [Preview](cli/preview.md) | Original bounds, destination and selection | Confirm the reviewed import or inspect changed evidence. |
| [Collect in batches](cli/checkpoints.md) | Journal, source continuity and confirmed ranges | Retry unfinished segments on their original owners. |
| [Finish](cli/end.md) | Saved declaration and actual metric coverage | End, defer or retain a gap. |
| [Recover](cli/diagnostics.md) | Diagnostic code, retry guidance and completed steps | Check the original target before repeating a write. |

## Maintain ART

- [Contributor instructions](../AGENTS.md) explain repository policy,
  local checks and release preparation.
- [Architecture](architecture.md) maps durable records, attribution,
  measurement bounds, private state and publication to the implementation.
- [Registry rules](registry.md) cover identity evidence and reference
  pricing. [Library examples](../registry/README.md) use the embedded snapshot.
- [Add a reader](sources/adding-a-source.md) using the common [identity](sources/identity.md)
  and [range](sources/ranges.md) rules. Run the
  [attribution regressions](acceptance-188.md) for hosted work.
