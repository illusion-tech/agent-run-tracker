# Agent Run Tracker (ART)

[English](README.md) · **简体中文**

ART 是一个命令行工具。它把编程助手的本地日志、Git 提交和 GitHub Issue 或 PR 关联起来，
帮你核对一项工作用了多少 Token、调用了哪些工具、费用如何估算，以及哪些记录还不完整。

[安装](#安装) · [查看真实报告](#试用示例) · [记录第一次 Run](#用到自己的项目) · [T3 Code](#在-t3-中跨引擎跟踪同一工作项) · [支持的工具](#支持的工具) · [升级](docs/compatibility.md#upgrades-move-forward)

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-CN/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/zh-CN/overview-light.svg">
  <img src="docs/images/zh-CN/overview-light.svg" alt="ART 把两次 Claude Code 运行的日志、8 次 Git 提交和 issue #135 汇成一份工作项报告：Token 至少 1.09 亿，估算费用至少 35.47 美元，评审返工 6 轮，日志记录有缺口。">
</picture>
</p>

## 安装

ART 官方支持 Linux 和 Windows。macOS 用户可自行尝试从源码构建。项目不提供 macOS 预编译包、常规 CI 验证或兼容性保证。

**下载可执行文件。** [v0.13.0 发布页][release]提供 Windows（`x86_64`）和 Linux（`x86_64`、`aarch64`，glibc 2.35 或更高版本）的程序，解压后放到 `PATH` 中的目录即可。发行说明介绍了如何验证下载的文件。

**用 cargo-binstall 安装同一份程序：**

```sh
cargo binstall --strategies crate-meta-data agent-run-tracker@0.13.0
```

**从源码安装。** 需要 Rust 1.100.0 或更高版本，以及 C 编译器和链接器。

```sh
cargo install agent-run-tracker --version 0.13.0 --locked
```

运行 `art --version`，输出以 `art 0.13.0` 开头就说明安装好了。

## 试用示例

用[公开数据仓][runs]中的一份快照重现 [ART #135][issue135] 的报告。
数据下载后，查询可在本地离线完成，不会读取你自己的会话。

```sh
git clone https://github.com/illusion-tech/laneflow-agent-runs.git
git -C laneflow-agent-runs switch --detach 3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222
art --lang zh-CN --repo agent-run-tracker --data-repo laneflow-agent-runs report task 'gh:illusion-tech/agent-run-tracker#135'
```

用 `art 0.13.0` 和上面的数据提交可以重现以下数字。如果 Git 无法克隆 SHA-256 仓库，
可下载[同一份快照的 ZIP][snapshot]，将 `--data-repo` 指向解压出的目录。

### 读懂这份报告

- Claude Code 分两次 Run 完成调研和实现。**8 次提交**都来自实现阶段，PR 经历了 6 轮返工。
- 已观测到 **109,375,334 个 Token**，约 99% 来自缓存读取。按公开 API 价格估算，这部分用量约合 **35.47 美元**。两次 Run 的日志都有缺口，Token 和费用总量仍然未知。
- **426 次工具尝试**都有结果，**429 条已观测请求**的执行结果均未获确认。这 855 条记录都缺少可核验的执行者身份，所以报告显示“主体未知 855”。

<p align="center">
<img src="docs/images/zh-CN/report.svg" alt="终端中的 ART 报告：issue #135 有两次 Run，都成功但记录有缺口；Token 总量未知，已观测输入 108,959,823、输出 415,511；估算费用已观测 35.4727098 美元；PR 返工 6 轮。">
</p>

<details>
<summary>完整的文字版报告</summary>

```text
ART  /  工作项  gh:illusion-tech/agent-run-tracker#135   [覆盖情况不确定]
记录覆盖        2 次 Run 中有 0 次记录完整  ·  0 次失败或取消
Token 数        总量 未知
已观测          输入 108,959,823 Token  ·  输出 415,511 Token
指标完整度      请求数下界  ·  Token 下界  ·  费用下界  ·  已观测样本中，工具结果 426/426，请求延迟 404/429，模型归属 429/429
按成员归属      gh:illusion-tech/agent-run-tracker#135  ·  已归属 ≥109,375,334 Token  ·  共享 0  ·  组内待分配 0  ·  未归属 0  ·  工具尝试 426
归属缺口        待分配成员 0  ·  主体未知 855  ·  范围外记录 0

运行 ──────── 显示 2/2   ·   告警显示 2/2
! run_01ma8vcbf2rcxby4d6x7cas3mv  research        succeeded / partial
  └─ missing_response_records,transcript_unrecorded_calls
! run_01ma8wnnyc9xk96zgys4ssmnyf  implementation  succeeded / partial
  └─ missing_response_records,missing_response,transcript_unrecorded_calls

活动 ──────── 1 次 Run 未关联提交
请求            已见 429  ·  总数 未知  ·  单次请求延迟未知
记录            429 条单次请求  ·  0 份快照  ·  0 条整轮用量  ·  0 条运行级记录
估算费用        合计 未知 USD  ·  已观测 35.4727098 USD
费用口径        pricelist_recomputed  ·  2026-12-30
价格表          anthropic/claude-opus-5-5 @ 2026-12-03（standard_5m_cache）  ·  核对 2026-12-30  ·  注册表 0.13.0
定价缺口        incomplete_usage
模型            anthropic/claude-opus-5-5[xhigh]  ·  411 条记录
模型            anthropic/claude-opus-5-5[high]  ·  18 条记录
工具            426 次调用  ·  426 次尝试  ·  累计 1,704,018 ms
                活动区间并集 1,699,798 ms
请求结果        暂无已确认结果  ·  待定 0  ·  未知 429  ·  冲突 0
PR 返工         0 个无返工  ·  1 个有返工  ·  0 个未知  ·  已观测 6 轮
```

</details>

保留示例中的数据仓、数据集和工作项 ID，换用下列查询可以继续追踪这项工作。

| 想了解什么 | 查询 |
| --- | --- |
| 哪些 Run 覆盖不完整？ | 使用 [`report runs`](docs/cli/details.md#run-details-within-a-work-item)，在 ID 后加 `--incomplete` |
| Token 和费用分布在哪些环节？ | 使用 [`report breakdown`](docs/cli/coverage.md#work-item-breakdown)，按角色、模型、入口、引擎或执行者分组 |
| 每条请求和工具调用由谁执行？ | 使用 [`report task`](docs/cli/members.md#member-attribution-and-corrections)，在 ID 后加 `--members` |

脚本可用 `art --json` 并检查[退出码][exit]和 [`metric_coverage`](docs/cli/coverage.md#effective-coverage)。
查询成功时，未知总量仍可能是 `null`。加 `--compact` 可查看[简报][reports]，也可以[比较同类工作项](docs/cli/compare.md#comparing-work-items)。

用 [`art --json describe run end`](docs/cli/preflight.md#offline-command-description) 离线查看当前版本的命令说明，也可以换成其他命令路径。
写入失败时，先从标准错误的[诊断](docs/cli/diagnostics.md#json-streams-and-failures)中核对已完成的步骤和重试建议。

## 用到自己的项目

一个 **Run** 记录同一执行者的一段工作。一个**工作项**对应一个 GitHub Issue 或 PR，可以关联多次 Run。
把记录放在项目之外的**数据仓**。本机使用只需普通目录，与团队共享时再用 Git 管理。

下面用 Claude Code 命令行版和 `example/widget` 项目演示。
使用 [T3 Code 桌面端](#在-t3-中跨引擎跟踪同一工作项)或其他工具时，请先[选择对应来源](#支持的工具)。

### 准备数据仓（只需一次）

新建一个目录，在其中创建 `data/v1/datasets.json`，写明 `widget` 这组记录属于哪个 GitHub 仓库：

```json
{
  "schema_version": 1,
  "datasets": {
    "widget": { "work_items": "gh:example/widget" }
  }
}
```

### 记录一次 Run

在项目工作树打开 POSIX shell，指定已获准使用的数据目录。示例保留已有默认配置，以下步骤在同一窗口运行。

```sh
data=/path/to/agent-runs
task='gh:example/widget#42'
widget_art() { art --json --data-repo "$data" --repo widget "$@"; }
widget_art preflight --task "$task" --harness anthropic/claude-code/cli
```

**只有在获准跟踪且 `decision` 为 `start` 时才开始。** 核对数据集、工作项、版本锁定和读取器。退出码 0 也可能表示 `stop`。遇到其他结果，请先[检查工作树][recovery]。

```sh
widget_art run start --task "$task" --harness anthropic/claude-code/cli
```

从回执保存 `run_id` 和 `year_month`，为本次任务新开 Claude Code 会话。每次提交后核对并关联提交 ID。没有提交时跳过最后一行。

```sh
run='REPLACE_WITH_RUN_ID'
month='REPLACE_WITH_YEAR_MONTH'
widget_art run link-commit --expect-run "$run" --oid "$(git rev-parse HEAD)"
```

**预览会话日志。** 会话结束且获准读取日志后，在 `~/.claude/projects/` 下找到正确的文件。仅在文件不再追加时使用 `--finalize`。

```sh
log=/path/to/session.jsonl
widget_art ingest inspect claude-code --file "$log" --finalize --run "$run" --year-month "$month"
```

核对来源、范围、模型和请求数，确认 `redaction_violations` 为空。获准导入后使用本次预览返回的 `selection`。证据变化时重新预览。

```sh
selection='REPLACE_WITH_SELECTION'
widget_art ingest claude-code --file "$log" --finalize --expect-run "$run" --year-month "$month" --expect-selection "$selection"
widget_art run readiness --run "$run" --year-month "$month"
```

**收尾并查看报告。** 先看 `can_end` 和 `suggested_declaration`。即使没有待处理的请求，转录也可能缺少完整性证据。如果任务成功，且唯一缺口为 `transcript_unrecorded_calls`，按已知下界记录。

```sh
widget_art run end --expect-run "$run" --status succeeded --require-ready \
  --completeness partial --gap-reason transcript_unrecorded_calls
```

若 `can_declare_complete` 为真且已核对全部工作，去掉第一行末尾的续行符和第二行的两个选项。其他情况先[核对缺口](#记录不完整时怎么办)。重试时沿用原 Run ID。

```sh
widget_art report task "$task" --fields total_runs,total_tokens,metric_coverage.total_tokens
```

若 `total_tokens` 为 `null`，查看 `metric_coverage.total_tokens`。状态为 `lower_bound` 时，`value` 表示已核实的 Token 数下界。

### 记录不完整时怎么办

| 情况 | 处理方法 |
| --- | --- |
| 用了子代理、压缩过上下文或一个会话处理了多个工作项 | [逐个导入相关文件，限定所属区间][claude]。 |
| 请求或工具仍在等待结果 | 日志补齐后重新导入原区间。Claude Code 转录需要提前收尾时，使用真实工作状态和 `--completeness partial`。区间均已确认且只有工具待定时用 `--gap-reason pending_tool_result`。缺少模型响应时用 `missing_response_records`。 |
| 没有用量，也没有待处理项 | 用 `--completeness partial --gap-reason missing_usage`。其他情况见[结束 Run][finish]。 |
| 报告显示 `partial` | 运行 `art report doctor`。仅缺工具结果时，Token 总量仍可能是精确值。 |
| 上次 Run 仍处于活动状态 | 按[恢复流程][recovery]处理。原执行者已交出控制权时，可[交接工作树](docs/cli/runs.md#hand-off-a-worktree)。 |

经授权的编程助手可以按照 [Agent Skill][skill] 执行上述步骤。

## 支持的工具

| 工具 | 读取的日志 | 导入命令 |
| --- | --- | --- |
| T3 Code 桌面端 | 工作项时间线和已授权的 Codex、Claude Code 或 Antigravity 原生日志 | [`art ingest t3`](docs/cli/t3.md#collect-a-t3-task-across-engines) |
| Claude Code | 会话记录 | [`art ingest claude-code`](docs/sources/claude_code_transcript.md) |
| Claude Code | OpenTelemetry 日志，与会话记录二选一 | [`art ingest claude-code-otel`](docs/sources/claude_code_otlp.md) |
| Claude Code 云端会话，例如 Claude 项目线程 | 会话事件，在会话内读取 | [`art ingest claude-code-events`](docs/sources/claude_code_session_events.md) |
| Codex CLI | 事件日志或[经核验的进程及原生响应明细](docs/cli/meter.md#verified-codex-process-metering) | [`art ingest codex`](docs/sources/codex_cli_jsonl.md) |
| Codex Desktop | 会话日志 | [`art ingest codex`](docs/sources/codex_desktop_jsonl.md) |
| GitHub Copilot CLI、App | OpenTelemetry 文件，需在会话开始前启用 | [`art ingest copilot-otel`](docs/sources/copilot_otel.md) |
| Antigravity | 本地会话记录 | [`art ingest antigravity`](docs/sources/antigravity_transcript.md) |
| MiniMax Code | 会话日志 | [`art ingest mcode`](docs/sources/minimax_code_session_jsonl.md) |
| ZCode | 会话数据库 | [`art ingest zcode`](docs/sources/zcode_session_store.md) |
| OpenCode | 会话数据库 | [`art ingest opencode`](docs/sources/opencode_session_store.md) |

使用 Copilot 时，还可以用[会话日志](docs/sources/copilot_session_journal.md)核对已导入的 OpenTelemetry 记录。这一步不会增加用量。

各工具支持的版本、日志位置和范围选项不同，导入前请看对应页面。`--harness` 应填写哪个标识符，可以这样查询：

```sh
art registry lookup --harness "Codex"
```

### 在 T3 中跨引擎跟踪同一工作项

从 Codex 切到 Claude Code 再回到 Codex，需在同一工作项上记录三次 Run。引擎、提供方实例或原生会话变化时新开 Run。同一连续会话内只切换模型可沿用当前 Run。

1. 用 `art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex` [核对宿主与引擎](docs/adapters.md#hosting-a-native-engine)。
2. 用 `art ingest t3 --pages --plan` [规划分段](docs/cli/t3.md#plan-from-host-pages)。核对缺口和所需 Run，再导入已获授权的原生证据。
3. 长任务在启动记录仍可查时[保存检查点](docs/cli/checkpoints.md#resume-a-checkpointed-collection)，用 `art run checkpoints` 查看剩余范围。晚到的结果归原 Run。

## 数据与隐私

- **原始日志留在本地。** ART 只把选定的记录脱敏后写入数据仓，不保存提示词、回复正文和工具参数。
- **记录是普通文件。** Run 保存为 JSONL，可以直接审阅。SQLite 只是索引，随时可以重建。
- **发布由你决定。** 导入和生成报告都不会上传数据，只有 [`art publish`][publish] 会把记录推送到远端。
- **先取得许可。** 安装 ART 或 Skill 不等于获准采集或发布日志。共享之前，请审阅记录并运行 `art validate`。

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-CN/data-flow-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/zh-CN/data-flow-light.svg">
  <img src="docs/images/zh-CN/data-flow-light.svg" alt="本地日志、ART 的筛选与脱敏、JSONL 运行记录和本地报告都在你的电脑上。保留 Token 数、模型、工具名称、时间和状态；不写入提示词、回复正文、工具参数和本机路径。只有运行 art publish 时，记录才会推送到共享数据仓。">
</picture>
</p>

事件结构和脱敏规则由 [LaneFlow 遥测契约][contract]定义。

## 文档与求助

[按任务查找文档](docs/README.md) · [Agent 工作流程](skills/agent-run-tracker/SKILL.md) · [参与开发](AGENTS.md)

| 目标 | 英文指南 |
| --- | --- |
| 安装或升级 | [从审阅过的提交构建][build] · [发行说明][releases] · [兼容性与升级](docs/compatibility.md) |
| 配置命令行 | [命令][cli] · [配置][config] · [显示语言][language]（`--lang zh-CN` 或 `ART_LANG=zh-CN`） |
| 接入工具 | [适配器指南](docs/adapters.md) · [入口、引擎与模型标识符](docs/registry.md) |
| 核实结果 | [独立证据](docs/cli/evidence.md#independent-request-evidence) · [交付与审阅](docs/cli/members.md#work-results-and-handoffs) · [架构与提交映射](docs/architecture.md) |

遇到问题时，请用最小示例[提交 Issue][issues]，避免附上私有日志或凭据。

## 许可证

[Apache License 2.0](LICENSE)

[issue135]: https://github.com/illusion-tech/agent-run-tracker/issues/135
[runs]: https://github.com/illusion-tech/laneflow-agent-runs
[snapshot]: https://github.com/illusion-tech/laneflow-agent-runs/archive/3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222.zip
[finish]: skills/agent-run-tracker/references/ingestion.md#finish-once
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.13.0
[releases]: https://github.com/illusion-tech/agent-run-tracker/releases
[claude]: skills/agent-run-tracker/references/sources/claude_code_transcript.md
[recovery]: docs/cli/worktrees.md#startup-and-failure-recovery
[skill]: skills/agent-run-tracker/references/installation.md
[publish]: docs/cli/publish.md#publication-art-publish
[contract]: https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md
[exit]: docs/cli/diagnostics.md#5-exit-code-contract
[reports]: docs/cli/reports.md#reporting--diagnostics-art-report
[language]: docs/cli/configuration.md#display-language
[cli]: docs/cli-design.md#4-command-tree
[config]: docs/cli/configuration.md#2-global-options--configuration-precedence
[build]: skills/agent-run-tracker/SKILL.md#check-or-install-the-cli
[issues]: https://github.com/illusion-tech/agent-run-tracker/issues
