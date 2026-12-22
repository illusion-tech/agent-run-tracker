# Agent Run Tracker (ART)

[English](README.md) · **简体中文**

ART 把 AI 编程助手的每次运行（Run）与 Git 提交、工作项关联起来。一份报告就能说明：哪些 Run 参与了改动，日志记录了哪些模型和工具调用，其中多少用量可以核实。

ART 可以读取 Claude Code、Codex、GitHub Copilot、Antigravity、MiniMax Code、ZCode 和 OpenCode 的日志。缺少记录的用量一律保留为未知，ART 也不给代码质量打分。

[读懂报告](#读懂报告) · [运行示例](#运行示例) · [接入项目](#接入项目) · [脚本和 CI](#脚本和-ci)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-CN/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/zh-CN/overview-light.svg">
  <img src="docs/images/zh-CN/overview-light.svg" alt="ART 将 Agent 日志和 Git 提交关联到工作项 #42。报告显示两次运行中，一次记录完整，另一次仅部分覆盖。">
</picture>

## 读懂报告

**两次 Run 都成功了，为什么 Token 总量还是未知？** 在这组[合成数据][sample]中，负责实现的 Run 为工作项 `gh:example/widget#42` 关联了一次提交。负责评审的 Run 也成功结束，但缺少部分回复记录，所以两次 Run 中只有一次记录完整。报告开头先列出观测到的用量和缺口：

```text
ART  /  TASK  gh:example/widget#42   [UNCERTAIN]
Coverage        1 / 2 runs complete  ·  0 failed or cancelled
Tokens          unknown total
Observed        1,200 input tokens  ·  300 output tokens

RUNS ──────── 2/2 shown   ·   warnings 1/1 shown
! run_01m9t077rddcfmcdtb0rk6btyv  review          succeeded / partial
  └─ missing_response_records
✓ run_01m9t0761tqytddpqpf3y53tbg  implementation  succeeded / complete
```

这个工作项至少用了 1,200 个输入 Token 和 300 个输出 Token，完整总量未知。`1 / 2` 数的是 Run，不是 Token，不能用来推算缺了多少 Token。报告后面还统计到一次工具调用，它的名称 `cargo_test` 可以在[负责实现的 Run 记录][implementation]中查到。

## 运行示例

示例只在本地运行，不会发布数据。无需安装编程助手、准备真实日志、克隆 Git 仓库或预先配置 ART。

请使用与本页同一版本的[示例数据][sample]：在 [v0.10.0 发布页][release]下载 **Source code (zip)**，解压后进入本页所在的目录。

### 安装命令行工具

如果 `art --version` 的输出以 `art 0.10.0` 开头，可以直接[生成报告](#生成报告)。

**预编译程序。** [发布页][release]提供 Linux（`x86_64` 和 `aarch64`，需要 glibc 2.35 或更高版本）、搭载 Apple 芯片的 macOS 和 Windows（`x86_64`）的可执行文件。发行说明介绍了如何用构建来源证明验证下载的文件。验证后，把可执行文件放到 `PATH` 中的目录。

**从源码安装。** 需要通过 [rustup][rustup] 安装 Rust 1.100.0 工具链，准备本机 C 编译器和链接器，并把 Cargo 的 `bin` 目录加入 `PATH`：

```sh
cargo +1.100.0 install agent-run-tracker --version 0.10.0 --locked
art --version
```

如需保留已有的 ART 版本，请在安装命令中用 `--root` 指定新目录，并在当前终端把该目录下的 `bin` 放在 `PATH` 首位。要接入的项目不需要添加 Cargo 依赖。

### 生成报告

按终端类型选择一段命令。它把示例复制到临时目录，并让 ART 使用该目录下一个尚不存在的配置文件路径，所以不会影响你已有的设置。ART 在内存中生成报告，不需要联网，可能会在临时目录的 `.art/` 下写入本地状态。

**Linux · POSIX shell**

```sh
(
    set -eu
    box=$(mktemp -d)
    cp -R examples/first-report/data "$box/"
    export ART_CONFIG="$box/config.json"
    art --data-repo "$box" --repo demo report task 'gh:example/widget#42'
)
```

**Windows · PowerShell 7.4 及以上**

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $box = [IO.Directory]::CreateTempSubdirectory('art-').FullName
    Copy-Item -LiteralPath ./examples/first-report/data -Destination $box -Recurse
    $previous = $env:ART_CONFIG
    try {
        $env:ART_CONFIG = Join-Path $box 'config.json'
        art --data-repo $box --repo demo report task 'gh:example/widget#42'
    } finally {
        $env:ART_CONFIG = $previous
    }
}
```

在评审 Run 的下方可以找到 `missing_response_records`。再把命令中的 `report task 'gh:example/widget#42'` 换成下面的查询试试：

| 想了解什么 | 查询 |
| --- | --- |
| 那次不完整的评审记录了什么 | [`report runs 'gh:example/widget#42' --incomplete`](docs/cli-design.md#run-details-within-a-work-item) |
| Token 和墙钟时间按角色如何分布 | [`report breakdown 'gh:example/widget#42'`](docs/cli-design.md#work-item-breakdown)，也可以加 `--by status`、`--by harness` 或 `--by model` 换一个维度 |
| 哪些工作修复或重试了之前的工作 | [`report links 'gh:example/widget#42'`](docs/cli-design.md#repair-and-retry-evidence)，本示例没有这类记录 |

给 Agent 读取时，在末尾加 `--compact` 可以得到带字段名的摘要；用 `art --json` 可以得到完整结果，`art --json --minify` 把同样的结果放在一行。

要比较同类工作项，可以在仓库根目录运行[对比清单示例](examples/cohort.json)：

```sh
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
```

清单提供模拟的验收结论，Run 记录提供 Token 投入的下界。实际比较需要哪些依据、多个工作项共享的 Run 如何计算，见[比较同类工作项](docs/cli-design.md#comparing-work-items)。

## 接入项目

安装 ART 或[可选的 Agent Skill][skill]，不代表已经获准采集或发布数据。请先取得授权，然后：

1. 在[适配器指南][adapters]中查看支持的日志和版本。[核对标识符、查找适配器][identity]可以离线完成，不需要打开日志。
2. 按[运行记录流程][workflow]确认数据写到哪里，用 `art --json run status` 检查当前工作树，再开始一次 Run。
3. 找到日志。对于 MiniMax Code、Codex Desktop 和 Claude Code Desktop，如果获准读取候选文件，ART 可以按原生会话 ID [定位会话文件](skills/agent-run-tracker/references/locating.md)。
4. [预览获准采集的范围][preview]，再按同样的范围导入。

如果有 Run 没有正常结束，请看[启动与恢复][recovery]，或[旧版 Windows 指针的恢复步骤][windows]。

## 数据边界

原始日志留在本地。ART 把选定的记录脱敏后写入数据仓：Run 的事件保存为 JSONL 文件，SQLite 索引随时可以由这些文件重建。共享之前，请审阅记录并校验整个数据目录。[发布][publish]是可选操作，需要另行授权。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-CN/data-flow-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/zh-CN/data-flow-light.svg">
  <img src="docs/images/zh-CN/data-flow-light.svg" alt="本地日志经筛选和脱敏后形成 JSONL 运行记录。可在本地生成报告，发布记录需另行授权。">
</picture>

[LaneFlow 遥测契约][contract]定义了事件结构和脱敏规则。[版本升级](docs/compatibility.md)只能向前，可能需要迁移数据，升级前请先阅读[发行说明][releases]。

## 选择显示语言

ART 内置英语和简体中文，用 `--lang` 选择：

```sh
art --lang zh-CN report task --help
art report task --lang=en --help
```

例如，把上面示例中的 `art --data-repo` 换成 `art --lang zh-CN --data-repo`，报告开头会变成：

```text
ART  /  工作项  gh:example/widget#42   [覆盖情况不确定]
记录覆盖        2 次 Run 中有 1 次记录完整  ·  0 次失败或取消
Token 数        总量 未知
已观测          输入 1,200 Token  ·  输出 300 Token
```

用 `ART_LANG=zh-CN` 或 `ART_LANG=en` 设定常用语言。命令行的 `--lang` 优先于它；`--lang auto` 只在本次调用中跟随系统语言。没有匹配的语言时使用英语。命令、选项、标识符，以及 Compact 和 JSON 输出，在各种语言下都相同。详见[语言选择规则](docs/cli-design.md#display-language)。

## 脚本和 CI

脚本请解析 `--json` 输出，并检查[退出码][exit]和[报告字段][reports]。命令成功时，未知的用量仍会是 `null`，所以解读总量之前请先看 `coverage_warnings`。

## 文档与求助

以下文档为英文。

- [命令行参考][cli] · [配置与缓存][config]
- [从审阅过的提交构建][build] · [安装 Skill][skill] · [通过 Symposium 分发][symposium]
- [执行框架与模型标识符](docs/registry.md) · [架构与提交映射](docs/architecture.md)
- [求助或反馈问题][issues]。请勿在 Issue 中粘贴私有日志或凭据。

## 许可证

[Apache License 2.0](LICENSE)

[sample]: examples/first-report/data/
[implementation]: examples/first-report/data/v1/repos/demo/runs/2026-12/run_01m9t0761tqytddpqpf3y53tbg.jsonl
[rustup]: https://rustup.rs/
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.10.0
[releases]: https://github.com/illusion-tech/agent-run-tracker/releases
[adapters]: docs/adapters.md
[identity]: skills/agent-run-tracker/SKILL.md#check-identity-offline
[skill]: skills/agent-run-tracker/references/installation.md
[workflow]: skills/agent-run-tracker/SKILL.md#bind-the-worktree-and-destination
[preview]: docs/cli-design.md#preview-identity-and-selection
[recovery]: docs/cli-design.md#startup-and-failure-recovery
[windows]: docs/cli-design.md#recover-an-older-windows-pointer
[publish]: docs/cli-design.md#publication-art-publish
[contract]: https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md
[reports]: docs/cli-design.md#reporting--diagnostics-art-report
[exit]: docs/cli-design.md#5-exit-code-contract
[cli]: docs/cli-design.md#4-command-tree
[config]: docs/cli-design.md#2-global-options--configuration-precedence
[build]: skills/agent-run-tracker/SKILL.md#check-or-install-the-cli
[symposium]: skills/agent-run-tracker/references/installation.md#optional-symposium-distribution
[issues]: https://github.com/illusion-tech/agent-run-tracker/issues
