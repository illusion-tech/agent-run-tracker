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

`art 0.7.0` 默认使用 Pretty 格式。报告开头就能看到已观测用量和覆盖缺口。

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

ART 已观测到至少 1,200 个输入 token 和 300 个输出 token，完整总量仍未知。`1 / 2` 表示两次运行中有一次记录完整，仅凭这个比例无法推算缺失的 token 数。[实现阶段的运行记录][implementation]还列出了报告中那次工具调用的名称 `cargo_test`。

## 运行示例

请用与本页同一版本的[示例数据][sample]。在 [v0.7.0 发布页][release]下载 **Source code (zip)**，解压后进入本页所在的根目录。

无需安装编程助手、提供真实日志、克隆 Git 仓库或预先配置 ART。示例只在本地运行，不会发布数据。

### 安装命令行工具

如果 `art --version` 输出 `art 0.7.0`，可直接[生成报告](#生成报告)。
首次安装需要通过 [rustup][rustup] 安装 Rust 1.100.0 工具链和 Cargo，准备本机 C 编译器与链接器，并将 Cargo 的 `bin` 目录加入 `PATH`。如需保留已有版本，在安装命令中用 `--root` 指定新目录，并在当前终端中将该目录下的 `bin` 放在 `PATH` 首位。

```sh
cargo +1.100.0 install agent-run-tracker --version 0.7.0 --locked
art --version
```

确认版本为 `art 0.7.0` 后再继续。[发行说明][release]列出了发布所用的源码提交。接入项目无需添加 Cargo 依赖。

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

在评审运行下方找到 `missing_response_records`。

- 把上面命令中的 `report task 'gh:example/widget#42'` 换成 `report runs 'gh:example/widget#42' --incomplete`，在这份示例中就只会列出这次记录不完整的[评审运行明细](docs/cli-design.md#run-details-within-a-work-item)。
- 给 Agent 读取摘要时，可在末尾加 `--compact`，逐行显示带字段名的结果。需要完整查询结果时，去掉文本选项，用 `art --json` 或单行的 `art --json --minify`。
- 把 `report task` 换为 [`report breakdown`](docs/cli-design.md#work-item-breakdown)，按角色查看 Token 和墙钟时间。也可用 `--by status`、`--by harness` 或 `--by model` 切换维度。仅在确认时钟可比后加 `--same-clock`。
- 用 [`report links`](docs/cli-design.md#repair-and-retry-evidence) 核对评审修复和重试的关联依据。工作项报告对两者重叠的请求只计一次。本示例未录入这类关联。

比较同类工作项时，可以在仓库根目录试用[队列清单示例](examples/cohort.json)。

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

## 选择显示语言

用 `art --help` 确认当前版本是否提供 `--lang`。开发版已内置英语和简体中文，上方示例使用的已发布版本 0.7.0 尚无此选项。在当前源码根目录可以直接试用。

```sh
cargo run --locked -- --lang zh-CN report task --help
cargo run --locked -- report task --lang=en --help
```

在支持该选项的版本中，给上面的示例命令加上 `--lang zh-CN`，例如把 `art --data-repo` 换成 `art --lang zh-CN --data-repo`，报告开头会显示以下内容。

```text
ART  /  工作项  gh:example/widget#42   [覆盖情况不确定]
记录覆盖        2 次 Run 中有 1 次记录完整  ·  0 次失败或取消
Token 数        总量 未知
已观测          输入 1,200 Token  ·  输出 300 Token
```

可用 `ART_LANG=zh-CN` 或 `ART_LANG=en` 设定常用语言。命令行的 `--lang` 优先，其中 `--lang auto` 会跳过环境变量，按系统偏好选择语言。没有匹配时使用英语。命令、选项、标识符、Compact 和 JSON 保持原样。详见[语言选择规则](docs/cli-design.md#display-language)。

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
[release]: https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.7.0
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
