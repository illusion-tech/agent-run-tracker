# Agent Run Tracker (ART)

[English](README.md) · **简体中文**

ART 把 AI 编程助手的运行记录与 Git 提交和工作项关联起来。打开一份报告，就能核对哪些运行参与了改动、日志记录了哪些模型和工具调用，以及能确认多少用量。

缺少记录的用量保留为未知。ART 不给代码质量打分。

[读懂报告](#读懂报告) · [运行示例](#运行示例) · [接入项目](#接入项目) · [脚本和 CI](#脚本和-ci)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-CN/overview-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/zh-CN/overview-light.svg">
  <img src="docs/images/zh-CN/overview-light.svg" alt="ART 将 Agent 日志和 Git 提交关联到工作项 #42。报告显示两次运行中，一次记录完整，另一次仅部分覆盖。">
</picture>

## 读懂报告

**两次运行都成功了，为什么 token 总量还是未知？** 在这组[合成数据][sample]中，负责实现的 Agent 为工作项 `gh:example/widget#42` 关联了一次提交。评审也成功结束了，但缺少回复记录。两次运行中只有一次记录完整。

下面是 `art 0.6.0` 对这个工作项执行 `report task` 时的原始输出节选。

```text
Tokens   : input=n/a (observed=1200, cache_read=n/a, cache_write=n/a)
           output=n/a (observed=300, reasoning=n/a)  total=n/a
Warnings :
  - run `run_01m9t077rddcfmcdtb0rk6btyv`: missing_response_records
Effort   : openai/gpt-5.4[high]=1
Tools    : calls=1 (attempts=1)  cumulative=1.2s  active_union=1.2s
```

ART 已观测到至少 1,200 个输入 token 和 300 个输出 token。完整总量仍为 `n/a`。覆盖率 50% 指两次运行中有一次记录完整。仅凭这个比例无法推算缺失的 token 数。在[实现阶段的运行记录][implementation]里，还能查到报告中这一次工具调用的名称 `cargo_test`。

## 运行示例

在 GitHub 上打开当前分支的仓库首页，选择 **Code → Download ZIP**，解压后进入本页所在的根目录。请用 `0.6.0` 版 CLI 读取与本页一起下载的[示例数据][sample]。`v0.6.0` 发布时的源码包还没有这份示例。

无需安装编程助手、提供真实日志、克隆 Git 仓库或预先配置 ART。示例只在本地运行，不会发布数据。

### 安装命令行工具

如果 `art --version` 输出 `art 0.6.0`，可直接[生成报告](#生成报告)。
首次安装需要通过 [rustup][rustup] 安装 Rust 1.100.0 工具链和 Cargo，准备本机 C 编译器与链接器，并将 Cargo 的 `bin` 目录加入 `PATH`。如需保留已有版本，在安装命令中用 `--root` 指定新目录，并在当前终端中将该目录下的 `bin` 放在 `PATH` 首位。

```sh
cargo +1.100.0 install agent-run-tracker --version 0.6.0 --locked
art --version
```

确认版本为 `art 0.6.0` 后再继续。[发行说明][release]列出了发布所用的源码提交。接入项目无需添加 Cargo 依赖。

### 生成报告

按终端类型选择下面一段命令。它会把示例复制到临时目录，并让 ART 使用该目录下尚不存在的配置文件路径。ART 在内存中生成报告，可能在临时目录的 `.art/` 下写入本地状态。安装完成后可离线生成报告。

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

检查两次运行中是否有一次记录完整。评审运行执行成功，但只有部分覆盖，缺口原因为 `missing_response_records`。

从当前源码构建的 CLI 直接运行示例命令就会显示 Pretty 报告。评审运行的覆盖缺口列在状态下方。

```text
! run_01m9t077rddcfmcdtb0rk6btyv  review          succeeded / partial
  └─ missing_response_records
```

如果 `art report task --help` 列出 `--compact`，可在命令末尾加上该选项，让 Agent 逐行读取带字段名的摘要。
两种文本展示相同的代表性运行。需要完整结果时，去掉显式的文本选项，在 `art` 后加上 `--json`，其余参数保持不变。
如果报告帮助列出 `--minify`，还可以用 `art --json --minify` 将完整报告以单行 JSON 传给脚本或 Agent。
如果 `art report --help` 列出 `breakdown`，把 `report task` 换为 `report breakdown`，即可按角色查看 Token 消耗和记录的墙钟时间。
也可用 `--by status`、`--by harness` 或 `--by model` 切换维度。仅在确认时钟可比后加 `--same-clock`。
详见[工作项投入分析](docs/cli-design.md#work-item-breakdown)和[报告与诊断](docs/cli-design.md#reporting--diagnostics-art-report)。
若帮助列出 `links`，可用 `report links` 核对[评审修复和重试的关联范围](docs/cli-design.md#repair-and-retry-evidence)。
工作项报告按请求去重，单列已关联小计。缺少独立时间证据的片段保留未知。

如果 `art report --help` 列出 `compare`，可以在仓库根目录试用[队列清单示例](examples/cohort.json)。

```sh
art --repo demo --data-repo examples/first-report report compare --cohort examples/cohort.json
```

示例清单提供模拟的独立验收结论，运行记录给出 Token 投入下界。比较开发方案时，应事先固定任务类型、难度、验收标准与观察期，分别阅读每个通过项的投入、交付周期和首次通过率。共享 Run 在整批中只计一次。详见[同类工作项比较](docs/cli-design.md#comparing-work-items)。

## 接入项目

先在[适配器指南][adapters]中查看支持的日志来源和版本。可以离线[核对标识符并查找适配器][identity]，无需读取会话。安装 ART 或[可选的 Agent Skill][skill] 不代表已获准采集或发布数据。

已获准读取候选日志且核实原生会话 ID 时，可为 MiniMax Code、Codex Desktop 和 Claude Code Desktop [只读定位会话文件](skills/agent-run-tracker/references/locating.md)。先检查已安装版本对应来源的 `locate.supported`。

获得采集授权后，按[运行记录指南][workflow]确认数据写入位置，用 `art --json run status` 检查当前工作树，并在导入前[预览获准采集的范围][preview]。如有未清理的运行指针，请查看[启动与恢复][recovery]或[旧版 Windows 指针恢复步骤][windows]。

## 数据边界

原始日志留在本地。ART 将选定的记录脱敏后写入数据仓，运行事件以 JSONL 保存。SQLite 索引可以重建。共享数据前请审阅记录并校验整个数据目录。[发布][publish]是可选操作，需另行授权。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/zh-CN/data-flow-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/zh-CN/data-flow-light.svg">
  <img src="docs/images/zh-CN/data-flow-light.svg" alt="本地日志经筛选和脱敏后形成 JSONL 运行记录。可在本地生成报告，发布记录需另行授权。">
</picture>

[LaneFlow 遥测契约][contract]定义事件结构和脱敏规则。[版本升级](docs/compatibility.md)只支持向前迁移，可能需要转换数据或重建缓存。升级前请阅读[发行说明][releases]。

## 脚本和 CI

自动化程序请用 `--json` 解析结果，并检查[退出码][exit]和[报告字段][reports]。命令成功时，未知用量仍可能为 `null`。解读总量前请检查 `coverage_warnings`。

## 文档与求助

以下 ART 专题文档以英文为主。

- [命令行参考][cli] · [配置与缓存][config]
- [从已核对的源码构建][build] · [安装 Skill][skill] · [通过 Symposium 分发][symposium]
- [执行框架与模型标识符](docs/registry.md) · [架构与提交映射](docs/architecture.md)
- [求助或反馈问题][issues]。请勿在 Issue 中粘贴私有日志或凭据。

## 许可证

[Apache License 2.0](LICENSE)

[sample]: examples/first-report/data/
[implementation]: examples/first-report/data/v1/repos/demo/runs/2026-12/run_01m9t0761tqytddpqpf3y53tbg.jsonl
[rustup]: https://rustup.rs/
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.6.0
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
