# Agent Run Tracker (ART)

[English](README.md) · **简体中文**

一个 issue，AI 编程助手先调研、再实现，又按评审意见改了六轮。一共用了多少 Token？哪次运行留下了提交？这些数字又有多少能核实？

ART 是一个命令行工具，从编程助手的本地日志中整理出答案，并把每次运行与 Git 提交、issue 或 PR 对应起来。日志里缺了什么，报告会直接写明，不会用估算值补上。

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-CN/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/zh-CN/overview-light.svg">
  <img src="docs/images/zh-CN/overview-light.svg" alt="ART 把两次 Claude Code 运行的日志、8 次 Git 提交和 issue #135 汇成一份工作项报告：Token 至少 1.09 亿，估算费用至少 35.47 美元，评审返工 6 轮，日志记录有缺口。">
</picture>
</p>

ART 自己的开发也用 ART 记录。下面是 [#135][issue135] 的真实报告，这个 issue 为 ART 加上了“会话结束后再收尾 Run”的功能。图中展示摘要。展开图下的文字版可查看完整报告，包括 429 条已观测请求的各项指标覆盖情况。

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
费用口径        pricelist_recomputed  ·  2026-12-29
价格表          anthropic/claude-opus-5-5 @ 2026-12-03（standard_5m_cache）  ·  核对 2026-12-29  ·  注册表 0.12.0
定价缺口        incomplete_usage
模型            anthropic/claude-opus-5-5[xhigh]  ·  411 条记录
模型            anthropic/claude-opus-5-5[high]  ·  18 条记录
工具            426 次调用  ·  426 次尝试  ·  累计 1,704,018 ms
                活动区间并集 1,699,798 ms
请求结果        暂无已确认结果  ·  待定 0  ·  未知 429  ·  冲突 0
PR 返工         0 个无返工  ·  1 个有返工  ·  0 个未知  ·  已观测 6 轮
```

</details>

从中可以看出：

- **谁做了什么**：一次调研，没有提交；一次实现，提交了 8 次，对应的 PR 经过 6 轮返工。
- **用了多少**：至少 1.09 亿个 Token，其中约 99% 是重复读取的缓存。按公开 API 价格估算，至少 35.47 美元，这不是实际账单。
- **有多可信**：两次运行的日志都有缺口，所以总量写“未知”，只给出能核实的下限。每个缺口的原因列在对应的 Run 下面。

支持 [T3 Code 桌面端、Claude Code、Codex、GitHub Copilot、Antigravity、MiniMax Code、ZCode 和 OpenCode](#支持的工具)。ART 只核对记录，不评价代码质量。

[安装](#安装) · [试用示例](#试用示例) · [用到自己的项目](#用到自己的项目) · [支持的工具](#支持的工具) · [数据与隐私](#数据与隐私)

## 安装

**下载可执行文件。** [v0.12.0 发布页][release]提供 Windows（`x86_64`）和 Linux（`x86_64`、`aarch64`，glibc 2.35 或更高版本）的程序，解压后放到 `PATH` 中的目录即可。发行说明介绍了如何验证下载的文件。

**用 cargo-binstall 安装同一份程序：**

```sh
cargo binstall --strategies crate-meta-data agent-run-tracker@0.12.0
```

**从源码安装，适用于 macOS 和其他系统。** 需要 Rust 1.100.0 或更高版本，以及 C 编译器和链接器：

```sh
cargo install agent-run-tracker --version 0.12.0 --locked
```

运行 `art --version`，输出以 `art 0.12.0` 开头就说明安装好了。

## 试用示例

上面的报告可以在你的电脑上重新生成。ART 的运行记录公开在 [laneflow-agent-runs][runs] 数据仓中。克隆后切换到生成上面报告的那个提交，再查询：

```sh
git clone https://github.com/illusion-tech/laneflow-agent-runs.git
git -C laneflow-agent-runs switch --detach 3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222
art --lang zh-CN --repo agent-run-tracker --data-repo laneflow-agent-runs report task 'gh:illusion-tech/agent-run-tracker#135'
```

数据固定在这个提交，价格表随 `art 0.12.0` 固定，所以数字应与上面完全一致。要看最新记录，运行 `git -C laneflow-agent-runs switch main`。

这个仓库使用 SHA-256 格式，旧版 Git 无法克隆。可以改为下载[同一提交的 ZIP][snapshot]，解压后把 `--data-repo` 的值换成解压出的目录 `laneflow-agent-runs-3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222`。准备好数据后，生成报告不需要联网，也不会读取你的日志。

把命令中的 `report task` 换成下面的查询，可以继续看：

| 想了解什么 | 查询 |
| --- | --- |
| 每次 Run 的耗时、提交数和缓存用量 | [`report runs`](docs/cli-design.md#run-details-within-a-work-item)，末尾加 `--incomplete` |
| Token 和费用怎样分布 | [`report breakdown`](docs/cli-design.md#work-item-breakdown)，默认按角色，可加 `--by model`、`--by harness` 或 `--by status` |

还可以[比较几个同类工作项](docs/cli-design.md#comparing-work-items)的投入和验收结果。

## 用到自己的项目

先认识三个词：

- 一个 **Run** 记录同一执行主体的一段工作。确认交出控制权后，可以[交接工作树](docs/cli-design.md#hand-off-a-worktree)。历史漏记的工作可以[追溯登记](docs/cli-design.md#register-missed-work)。
- **工作项**：Run 所做的事，即一个 GitHub issue 或 PR，写成 `gh:<owner>/<repo>#<编号>`。
- **数据仓**：存放 Run 记录的目录，放在项目之外。只在本机使用时，普通目录就可以；要与团队共享，再把它建成 Git 仓库。

下面以 Claude Code 命令行版和 `example/widget` 项目为例，请换成自己的路径和名称。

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

ART 不会代你创建这个文件；没有它，`art run start` 会报 `dataset_undeclared`。

接着把这个目录设为默认数据仓。路径请写绝对路径，已有的默认设置会被替换：

```sh
art init --data-repo /path/to/agent-runs --repo widget
```

### 记录一次 Run

以下命令都在项目的 Git 工作树中运行。一个工作树同时只能有一个活动的 Run，并行工作请使用不同的工作树。

1. 开始 Run，然后**新开**一个 Claude Code 会话来完成这项工作：

   ```sh
   art run start --task 'gh:example/widget#42' --harness anthropic/claude-code/cli
   ```

2. 每次提交后，把当前提交关联到这个 Run：

   ```sh
   art run link-commit
   ```

3. 工作完成并退出会话后，找到会话日志，通常是 `~/.claude/projects/<项目>/<会话 ID>.jsonl`。先预览，这一步不写入数据：

   ```sh
   art ingest inspect claude-code --file /path/to/session.jsonl --finalize
   ```

4. 确认请求数和模型无误后导入。`--finalize` 表示日志不会再增长，会话还在进行时不要使用：

   ```sh
   art ingest claude-code --file /path/to/session.jsonl --finalize
   ```

5. 每个文件的导入结果都显示“待处理请求”和“待处理工具”为 0 时，结束 Run，查看报告：

   ```sh
   art run end --status succeeded
   art report task 'gh:example/widget#42'
   ```

几种常见情况：

- **用了子代理或压缩过上下文**：这些日志在单独的文件里，需要[逐个导入][claude]。
- **一个会话做了几件事**：导入时要[限定时间范围][claude]，以免把别的工作算进来。
- **报告显示 `partial` 时**，用 `art report doctor` 查看原因，并查看任务 JSON 中的 [`metric_coverage`](docs/cli-design.md#effective-coverage)。仅缺工具结果时，已核实的 Token 总量仍可为精确值。
- **请求或工具尚未完成时**，等日志补齐后按相同区间重新导入。如需提前结束 Claude Code 转录记录的采集，选择实际工作状态和 `--completeness partial`。所有区间均已确认且仅工具待定时，用 `--gap-reason pending_tool_result`。缺模型响应时，用 `--gap-reason missing_response_records`。
- **没有导入日志，或者日志里没有用量**：如果没有待处理项，用 `--completeness partial --gap-reason missing_usage` 结束，不要使用默认的 `complete`。其他情况见[结束 Run 的选项][finish]。
- **Run 没有正常结束**：见[启动与恢复][recovery]。

也可以安装 [Agent Skill][skill]，让编程助手按同样的流程记录。

## 支持的工具

| 工具 | 读取的日志 | 导入命令 |
| --- | --- | --- |
| T3 Code 桌面端 | 工作项时间线和已授权的 Codex、Claude Code 或 Antigravity 原生日志 | [`art ingest t3`](docs/cli-design.md#collect-a-t3-task-across-engines) |
| Claude Code | 会话记录 | [`art ingest claude-code`](docs/sources/claude_code_transcript.md) |
| Claude Code | OpenTelemetry 日志，与会话记录二选一 | [`art ingest claude-code-otel`](docs/sources/claude_code_otlp.md) |
| Claude Code 云端会话，例如 Claude 项目线程 | 会话事件，在会话内读取 | [`art ingest claude-code-events`](docs/sources/claude_code_session_events.md) |
| Codex CLI | 事件日志 | [`art ingest codex`](docs/sources/codex_cli_jsonl.md) |
| Codex Desktop | 会话日志 | [`art ingest codex`](docs/sources/codex_desktop_jsonl.md) |
| GitHub Copilot CLI、App | OpenTelemetry 文件，需在会话开始前启用 | [`art ingest copilot-otel`](docs/sources/copilot_otel.md) |
| Antigravity | 本地会话记录 | [`art ingest antigravity`](docs/sources/antigravity_transcript.md) |
| MiniMax Code | 会话日志 | [`art ingest mcode`](docs/sources/minimax_code_session_jsonl.md) |
| ZCode | 会话数据库 | [`art ingest zcode`](docs/sources/zcode_session_store.md) |
| OpenCode | 会话数据库 | [`art ingest opencode`](docs/sources/opencode_session_store.md) |

各工具支持的版本、日志位置和范围选项不同，导入前请看对应页面。`--harness` 应填写哪个标识符，可以这样查询：

```sh
art registry lookup --harness "Codex"
```

### 在 T3 中跨引擎跟踪同一工作项

用 [`art ingest t3`](docs/cli-design.md#collect-a-t3-task-across-engines) 预览 T3 Code 桌面端的工作项，再导入每段已核实的记录。
引擎、提供方实例或原生会话发生变化时，新建一个 Run。仅切换模型或工作阶段时，可以沿用已核实的原会话。
Agent 可以在早期轮次移出 T3 历史窗口前[分批采集](skills/agent-run-tracker/references/ingestion.md#long-t3-threads)。ART 不会在后台自动读取日志。

读取日志前先[核对入口、引擎与来源](docs/cli-design.md#log-ingestion-art-ingest)。
使用 Codex 0.180.0 时，可用匹配的 T3 活动记录[选定根会话中的一轮](docs/cli-design.md#select-a-codex-turn-from-t3)，
先采集到已完成的条目，轮次结束后再补齐。中断前已观测的用量仍会保留。
提供已授权的完整转录和 ACP 服务端日志后，ART 可自动关联 Antigravity 的响应。其他启动记录见[预览复核流程](docs/cli-design.md#guarded-t3-imports)。

原执行者交出控制权后，可预览并确认 `run handoff`。晚到的结果仍归原 Run。
漏记的工作可先用 `run backfill` 登记历史区间，再单独导入用量。

用 `report breakdown --by runtime` 或 `--by agent` 比较各引擎或执行主体的投入。
[独立证据](docs/cli-design.md#independent-request-evidence)可以帮助发现漏记的请求，或补齐用量而不重复计数。
用 `report task` 查看[请求结果和重试](docs/cli-design.md#request-outcomes-and-retries)，成功率只统计已确认的结果。
用 `report task 工作项ID --members` [核对工作归属](docs/cli-design.md#member-attribution-and-corrections)，
[跟踪交付与审阅](docs/cli-design.md#work-results-and-handoffs)。发布前请核对整份文件涉及的工作项。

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

## 更多用法

- **脚本和 CI**：用 `art --json` 取得完整结果，并检查[退出码][exit]。命令成功时，未知的用量仍会是 `null`，解读总量前请先看 [`coverage_warnings`][reports]。
- **给 Agent 阅读**：在报告命令后加 `--compact`，得到更短的摘要。
- **显示语言**：默认跟随系统，也可以用 `--lang zh-CN` 或环境变量 `ART_LANG=zh-CN` [指定][language]。
- **升级**：数据只能向前迁移，升级前请先读[发行说明][releases]和[兼容性说明](docs/compatibility.md)。

## 文档与求助

以下文档为英文。

- [命令行参考][cli] · [配置][config] · [适配器指南](docs/adapters.md)
- [架构与提交映射](docs/architecture.md) · [工具与模型标识符](docs/registry.md)
- [从审阅过的提交构建][build]

遇到问题请[提交 Issue][issues]，不要粘贴私有日志或凭据。

## 许可证

[Apache License 2.0](LICENSE)

[issue135]: https://github.com/illusion-tech/agent-run-tracker/issues/135
[runs]: https://github.com/illusion-tech/laneflow-agent-runs
[snapshot]: https://github.com/illusion-tech/laneflow-agent-runs/archive/3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222.zip
[finish]: skills/agent-run-tracker/references/ingestion.md#finish-once
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.12.0
[releases]: https://github.com/illusion-tech/agent-run-tracker/releases
[claude]: skills/agent-run-tracker/references/sources/claude_code_transcript.md
[recovery]: docs/cli-design.md#startup-and-failure-recovery
[skill]: skills/agent-run-tracker/references/installation.md
[publish]: docs/cli-design.md#publication-art-publish
[contract]: https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md
[exit]: docs/cli-design.md#5-exit-code-contract
[reports]: docs/cli-design.md#reporting--diagnostics-art-report
[language]: docs/cli-design.md#display-language
[cli]: docs/cli-design.md#4-command-tree
[config]: docs/cli-design.md#2-global-options--configuration-precedence
[build]: skills/agent-run-tracker/SKILL.md#check-or-install-the-cli
[issues]: https://github.com/illusion-tech/agent-run-tracker/issues
