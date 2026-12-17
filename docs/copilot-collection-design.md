# ART GitHub Copilot 采集接入设计

状态：架构与技术决策已批准，可按方案实施；Phase 0 已开始，数据契约按能力分阶段冻结。本文不表示当前版本已可发布 Copilot 计量事实。

调研与设计日期：2026-12-14。

## 评审结论

**架构与技术决策通过，批准按方案实施。以《Copilot 调用身份与多来源归并契约》作为身份、归属、归并和覆盖率的规范依据，各项能力按既定发布门槛分别验收。**

采集通道、边界和隐私策略可以保留，Phase 0 可以开始。公开数据契约仍需分能力冻结：

1. OTel、session journal 和 SDK evidence 如何归并为唯一 Copilot 计量事实；
2. 一个 interaction、API call、message chunk、retry、tool 和 agent instance 如何分别标识；
3. 迟到证据如何补充未知字段，而不增加请求数或改变已确认字段；
4. 迟到 batch 如何绑定原 Run，而不是当前 active Run；
5. Complete/Partial/Unknown 如何由可执行的 coverage 规则产生；
6. 现有 `anchor_source_conflict`、claim、write/rebuild 保护如何继续成立。

调用身份和多来源归并的编码契约见
[Copilot 调用身份与多来源归并契约](copilot-call-contract.md)。

本文后续仅陈述范围、部署和阶段；身份、ownership、merge、coverage 的规范性规则以
该契约为准，避免同一算法在两份文件中分别维护。

## 1. 目标与范围

本设计为 ART 增加 GitHub Copilot 采集能力，覆盖：

- GitHub Copilot 桌面 App：`github/copilot/desktop`
- GitHub Copilot CLI：`github/copilot/cli`
- App/CLI 的本地 session
- 由 Copilot SDK 创建或控制的 session
- GitHub-hosted cloud task 的任务级汇总

第一期交付目标是：在用户授权且 Run 边界明确时，采集 Copilot 的模型请求、工具调用、token 用量和 subagent 关系，并将来源数据转换为 ART 的脱敏事件。

本设计不包含：

- 自动创建工作项
- 自动创建或发布 data repository
- 自动结束 ART Run
- 未经授权自动发布
- 把 prompt、assistant message、tool arguments/result、文件内容或 secret 写入公开记录
- 从不具备正式导出契约的 cloud session 猜测逐请求数据

## 2. 结论

推荐方案如下：

```text
共享 OpenTelemetry Collector
  + OTel、session journal、SDK 产生白名单 observation evidence
  + Copilot 归并层生成唯一 request/tool/agent relation fact
  + ART writer 负责跨 Run claim、冲突拒绝与持久化
  + Claude OTel logs 继续使用独立适配器
  + Agent Tasks REST 只用于 cloud task 汇总
```

Claude Code 与 GitHub Copilot 可以共用同一个 OTel Collector、endpoint、认证和后端，但不能共用业务适配器：

| 产品 | 主要 OTel 信号 | ART adapter |
| --- | --- | --- |
| Claude Code | `resourceLogs`，scope `com.anthropic.claude_code.events` | 现有 `claude_code_otlp` |
| GitHub Copilot | `resourceSpans`，`invoke_agent` / `chat` / `execute_tool` | 新增 `copilot_otel` |

原因是两者虽然都使用 OTLP，但事件名称、稳定 ID、用量字段、工具状态、subagent 层级和覆盖语义不同。可复用的只是 OTLP/JSON 的底层解析和传输基础设施。

本设计还保留 ART 当前约束：同一个 public source anchor 下，不得让两个独立 source
重复记账。OTel、session journal 和 SDK 是不同输入通道，不直接等同于 ART 的计量
source；它们必须归并后由一个 canonical Copilot source 写出唯一事实。

首版可采用更窄的能力边界：每个原始 session anchor 在一个 data repository 内只注册
一种 primary meter 和 key scheme；第二来源仅用于 reconciliation。只有在追加式归并、
跨 Run ownership 和顺序无关重建契约都通过测试后，才允许自动跨来源补字段。

## 3. 当前仓库状态

当前 ART：

- 已登记 `github/copilot/desktop`
- 已登记 `github/copilot/cli`
- 已增加 `copilot-otel` 显式 ingest 与 `copilot-session` reconciliation-only reader
- `src/capabilities.rs` 已列出两种 Copilot observation capability
- `copilot-otel` 只在显式 ingest 时生成公开事实；`copilot-session` 永不直接计量
- 已有 `claude_code_otlp` adapter，但它只读取 Claude Code 的 OTLP log records
- 已有可安装的 `agent-run-tracker` Skill，可由 Copilot App/CLI 发现
- 写入和 validate 已实施同一 public anchor 只允许一个 source 的保护
- 公开事件重放按固定 identity 和事实内容检查，不能天然支持任意 `null -> value`
  字段补全

因此当前可做格式探测、脱敏字段基数检查与首个 generation fixture 验证，还不能导入
Copilot 计量事实。显式 ingest 发布前必须先解决跨 source 归并；不能通过把每个
channel 给不同 anchor namespace 来绕过 `anchor_source_conflict`。

## 4. 端到端架构

```mermaid
flowchart LR
    A[Claude Code] -->|OTLP logs| C[Shared OTel Collector]
    B[Copilot App / CLI] -->|OTLP traces and metrics| C

    C --> D[claude-art.jsonl]
    C --> E[copilot-art.jsonl]

    D --> F[claude_code_otlp adapter]
    E --> G[Copilot OTel reader]

    H[Copilot session events.jsonl] --> I[Copilot journal reader]
    J[Agent Tasks REST] --> K[copilot_cloud_task adapter]
    L[Copilot SDK session stream] --> M[SDK live collector]

    G --> Q[Copilot observations]
    I --> Q
    M --> Q
    Q --> R[Copilot identity / merge / ownership]

    F --> N[Normalized ART events]
    R --> N
    K --> N

    N --> O[Run JSONL]
    O --> P[validate / report / publish]
```

### 4.1 Collector 分流

建议按以下资源属性路由到不同文件：

```text
service.name = claude-code | claude-code-desktop
  -> claude-art.jsonl
  -> art ingest claude-code-otel

service.name = github-copilot
  -> copilot-art.jsonl
  -> art ingest inspect copilot-otel   # read-only preview
  -> art ingest copilot-otel --run …   # explicit OTel-primary ingest
```

不要让现有 Claude adapter 直接读取混合文件。它会将非 Claude scope 视为 foreign record。共享 Collector 后应在 sink 层分流，而不是在 ART parser 内猜测信号所属产品。

### 4.2 Evidence 角色

| Evidence | 角色 | 是否直接计量 |
| --- | --- | --- |
| Copilot OTel `chat` span | OTel reader 的 call observation | 是，但只由其生成 canonical fact；不能与 journal 重复计数 |
| Copilot OTel `execute_tool` span | tool observation | 是，但只由 canonical merge 生成一次 fact |
| `session.usage_record` | journal 的 call/usage observation | 是 primary meter 时；否则只用于 corroboration/coverage，refinement capability 开启后才补字段 |
| `assistant.message` / turn events | message chunk 与 turn 的关联证据 | 否；不得按 message 计请求 |
| `session.shutdown` | session/模型/agent 级累计校验 | 否 |
| `session.usage_checkpoint` | checkpoint 与 resume 连续性 | 否 |
| metrics counters | aggregate reconciliation | 否 |

这里的“是”表示 evidence 可以被选为 session 的 primary meter；不表示多个 channel
可以各自写出 request。primary 在第一份 canonical accounting fact 时按原始 session
anchor 登记，所有 Run/worktree/选区复用，不允许同一 session 按 range 重新选择。

第一版只保证：

- primary meter 生成 canonical request/tool facts；
- secondary channel 做冲突检测、alias corroboration 和 coverage reconciliation；
- unknown-to-known refinement 已接入 projection：只补 unknown 字段，按 exact/lower-bound 确定性合并；
- secondary 不增加 call count、usage delta 或 claim。

详细归并与 field-evidence 规则见
[Copilot 调用身份与多来源归并契约](copilot-call-contract.md)。

## 5. Harness 与 source 注册

### 5.1 Harness

新增：

```text
github/copilot/cli
```

保留：

```text
github/copilot/desktop
github/copilot/web
```

判断规则：

| 用户入口 | Harness |
| --- | --- |
| GitHub Copilot App 本地 session | `github/copilot/desktop` |
| 终端运行 `copilot` | `github/copilot/cli` |
| 由 SDK 创建的 local session | `github/copilot/cli`，除非后续登记独立 SDK surface |
| GitHub.com/web session | `github/copilot/web` |
| cloud-hosted session | 不因内部运行 CLI runtime 而自动改为 `cli` |

### 5.2 Source

建议分开登记：

```text
copilot_otel
copilot_session_journal
copilot_cloud_task
copilot_sdk_events
```

其中：

- `copilot_otel`：App、local CLI 和 Agent Host 的 OTel reader channel
- `copilot_session_journal`：本地历史回填、crash 恢复和 OTel fallback reader channel
- `copilot_cloud_task`：cloud task 的任务级元数据与 usage amount
- `copilot_sdk_events`：仅用于 SDK 直接控制的 live session

这些是 reader/source capability 名称，不是四个可同时计量同一 anchor 的 accounting
source。归并后的公开 facts 使用统一 canonical Copilot accounting source。

## 6. 主方案：`copilot_otel_jsonl`

### 6.1 CLI 形式

当前支持整文件 inspect：

```sh
art --json ingest inspect copilot-otel \
  --file "$otel_log"
```

显式导入要求一个完整 source session、已验证的 root `invoke_agent`、以及显式
`--run`：

```sh
art --json ingest copilot-otel \
  --file "$otel_log" \
  --source-anchor "$session_id" \
  --since-ms "$start" \
  --until-ms "$end"
```

### 6.2 识别条件

只接受满足以下条件的 OTLP signal：

- Phase 0 local file exporter：每个非空行是 flattened `span`/`metric` JSON
  record；当前实现只支持这一 generation；
- Phase 3 OTLP 网络接收端：每个非空行是合法 OTLP/JSON document，span 位于
  `resourceSpans`；
- resource 或 scope 能识别为 GitHub Copilot
- `gen_ai.operation.name` 属于已支持集合
- request span 至少具有一个可用 conversation/session ID
- request 有可复现的 span ID、response ID 或其他稳定 API-call ID

至少支持：

```text
invoke_agent
plan
chat
execute_tool
```

其他 operation 只记录 diagnostic，不作为 request 或 tool。

### 6.3 Span 层级

```text
invoke_agent
  ├── chat
  ├── execute_tool
  ├── chat
  └── invoke_agent [subagent]
        ├── chat
        └── execute_tool
```

`invoke_agent`：

- 建立 task/user invocation 边界
- 建立 main agent 与 subagent 关系
- 提供 aggregate reconciliation
- 不能被当作逐 API call 写入

`chat`：

- 一个模型 API call
- 主请求事实来源

`execute_tool`：

- 一个工具执行
- 主工具事实来源

### 6.4 Request 字段映射

| Copilot OTel evidence | ART 字段 | 规则 |
| --- | --- | --- |
| `gen_ai.conversation.id` | `source_anchor` | 私有关联；公开前 hash |
| `gen_ai.response.id` / verified `apiCallId` | canonical call alias | 只在 supported generation 证明为 per-call ID 后作为 strong ID |
| `traceId + spanId` | OTel observation ID | 可作为 OTel primary generation 的 call-key fallback，但只表示该 span |
| `gen_ai.request.model` | requested model evidence | 与 resolved model 分开保存 |
| `gen_ai.response.model` | resolved model evidence | actual-model projection 优先使用，缺失时按 evidence level fallback |
| `gen_ai.usage.input_tokens` | `input_tokens` | Copilot input 包含 cache |
| `gen_ai.usage.cache_read.input_tokens` | `cache_read_input_tokens` | input 子集 |
| `gen_ai.usage.cache_write.input_tokens` | `cache_write_input_tokens` | input 子集 |
| `gen_ai.usage.output_tokens` | `output_tokens` | 包含 reasoning |
| `gen_ai.usage.reasoning.output_tokens` | `reasoning_output_tokens` | output 子集 |
| span start/end | started/ended/latency | 不使用 receiver arrival time |
| `github.copilot.interaction_id` | private grouping evidence | 不能单独作为 call identity |
| `github.copilot.turn_id` | private correlation | 不公开原值 |
| `github.copilot.request.type=compaction` | request | 作为真实模型调用，不得漏计 |
| span status / `error.type` / finish evidence | status | `UNSET` 不等于 pending，也不自动等于成功；使用终态判定表 |
| `gen_ai.agent.id` | agent definition evidence | 不能当作 instance ID |
| envelope/span `agentId` 或 verified instance ID | agent instance evidence | 同一 definition 的多个 instance 保持独立 |

Copilot token 语义应为：

```rust
Input::Subsets
```

原因：

- cache read/write 是 input 的子集，不是 input 的额外加项
- reasoning 是 output 的子集
- 不得将 cache 或 reasoning 再加到 total tokens
- 不从 `input - cache` 推导 exact `uncached_input_tokens`；只直接报告时保存

request 统计单位是 supported generation 中被 trace/accounting 证明的实际 API call
attempt。logical request、turn 和 assistant message 都不直接增加 request count；同一 call
拆成多个 message chunk 时仍只计一次。

### 6.5 Tool 字段映射

| Copilot OTel evidence | ART 字段 |
| --- | --- |
| `gen_ai.tool.call.id` | `tool_call_id` / native ID |
| `gen_ai.tool.name` | `tool_name` |
| `gen_ai.tool.type` | `tool_category` |
| span start/end | tool timing |
| span status / `error.type` | succeeded / failed / unknown |
| parent span | invocation/hierarchy 关联 |

parent span 只证明 invocation 层关系，不自动证明 tool 属于某次具体 `chat`。tool-to-
request 关联必须来自显式 `toolCallId`、assistant `toolRequests`、API association 或
verified journal evidence。

以下字段是敏感内容，ART 不读取：

```text
gen_ai.input.messages
gen_ai.output.messages
gen_ai.system_instructions
gen_ai.tool.definitions
gen_ai.tool.call.arguments
gen_ai.tool.call.result
```

默认 OTel content capture 保持关闭。即使后端收到这些属性，ART parser 也必须只读取白名单字段。

### 6.6 Billing 字段

禁止直接映射为 `cost_usd`：

- `github.copilot.cost`
- `github.copilot.nano_aiu`
- premium request count
- SDK `totalNanoAiu`

原因：

- `github.copilot.cost` 是模型 multiplier，不是货币
- `nano_aiu` 是 GitHub AI unit 记账单位，不是 USD
- root `invoke_agent` 与 child `chat` 可能同时携带 `nano_aiu`

一期可完全忽略 billing 值。若需要保留对账证据，只允许将受 whitelist 的数值写入 `raw_usage`，并明确 `cost_usd = null`。

不得同时累计 root 与 child 的 `nano_aiu`，否则双重计费。

### 6.7 Terminal state

OTel status 与 completion 状态不能混为一个字段。

判定输入至少包括：

- `startTimeUnixNano`
- `endTimeUnixNano`
- OTel `status.code`
- `error.type`
- `finish_reasons`
- structured cancel/abort evidence

| Evidence | ART 状态 |
| --- | --- |
| 无 end time | pending |
| end time + explicit error | failed |
| end time + structured cancel | cancelled |
| end time + `status=OK` | succeeded |
| end time + `status=UNSET` + compatible terminal finish reason | succeeded |
| end time + 无足够 terminal evidence | unknown |

`UNSET` 既不等于 pending，也不自动等于成功。

模型 `chat` span 的 finish reason 只能用于该 operation/generation。tool 终态使用
structured tool completion、span error/status 和 cancel evidence，不要求模型 finish reason。

### 6.8 Agent hierarchy

必须分开标识：

```text
agent definition
agent instance
agent invocation
model call
tool execution
```

OTel `gen_ai.agent.id` 描述 definition；SDK event envelope 的 `agentId` 描述 instance。
同一个 definition 可以产生多个并行 instance。两者不得互换，也不得只用 definition ID
合并 Run tree。

第一版若不支持完整嵌套 graph，已有可靠 evidence 时可公开脱敏的：

- instance digest；
- parent invocation relation；
- 每个 call/tool 的 instance attribution；
- root/subagent scope。

缺少 instance evidence 时不生成 instance digest，保留 invocation-level relation 与
`instance_attribution=unknown`。

内部 subagent 不因此自动创建 ART Run。它仍是所属 ART Run 的 tree evidence。

## 7. 回填方案：`copilot_session_events_jsonl`

### 7.1 输入边界

只接受用户明确选择的单个 session event file，例如：

```text
~/.copilot/session-state/<session-id>/events.jsonl
```

不得：

- 扫描整个 session-state root 后自行选择
- 从目录名猜 work item
- 从任意 active session 推断 Run
- 读取用户未授权的 session

### 7.2 建议读取事件

reader 必须区分：

- source session：实际产生 call/usage 的 session scope；
- evidence container：读取到 event 的 parent/file/stream；
- parent invocation / Run relation：child evidence 的归属。

forwarded subagent evidence 的 identity 不得以 parent evidence container 作为 source anchor。
Phase 0 未能稳定证明时，该组合只允许 inspect/pending，不允许计量。

| Event | 用途 |
| --- | --- |
| `session.start` / `session.resume` | runtime、session、model evidence |
| `assistant.turn_start` / `turn_end` | turn 生命周期与调用关联 evidence，不直接等于 request count |
| `assistant.message` | message ID、tool requests、可选 output token |
| `tool.execution_complete` | tool call ID 和终态 |
| `session.usage_record` | per-call token 与 accounting identity |
| `session.compaction_complete` | compaction request usage |
| `subagent.started/completed` | subagent 层级 |
| `session.usage_checkpoint` | cumulative accounting checkpoint |
| `session.shutdown` | session/model/agent totals 校验 |
| `session.task_complete` | best-effort task diagnostic |

### 7.3 `session.usage_record`

当前 Copilot runtime 已观察到持久化的 per-call usage record。journal primary
generation 经过 fixture 验证后，可以使用：

```text
usage.accounting.usageId
```

但 identity 必须至少结合其 namespace 与 source session scope：

```text
usage.accounting.sourceSessionId
usage.accounting.sequence
usage.apiCallId
```

若 supported generation 证明 `apiCallId` 一致，才可与 `assistant.message` join。
不能只因两个时间点或 token tuple 相近就建立关联。

该事件尚需按 runtime generation 建立稳定 fixture，不应假设所有旧版都有。adapter contract 必须明确：

- 最低支持版本
- 必需字段
- optional 字段
- 同一 usage ID 不同内容时失败
- sequence gap 的解释边界
- interrupted call 如何声明 coverage
- source session 与 evidence container 的 mapping
- failed call 有 dispatch evidence 但无 usage 时如何计 request

### 7.4 Identifier role

不使用无语义的“preferred ID”列表。各 identifier 按以下角色处理：

| Evidence | 角色 |
| --- | --- |
| `accounting.sourceSessionId + usageId` | journal generation 中经过验证的 accounting identity |
| verified `apiCallId` | 跨 message chunk/call evidence 的 strong call ID |
| `traceId + spanId` | OTel span observation ID；只有 OTel 是 primary 时可生成 call key |
| `logicalRequestId + attemptIndex/retryIndex` | retry/attempt 分组，不天然等同于 billed call |
| `interactionId` | interaction 分组，只用于校验 |
| `messageId` / event ID | message/event identity，不直接等于 API call |
| provider response ID | 仅在 supported generation 验证后作为 call alias |

一个 interaction 可能包含多个 call；一个 call 可能包含多个 assistant message chunk。
不能用 interaction 或 message ID 单独生成 request。
支持 generation 已证明的 API call attempt，即使缺少 usage，也计一个 request，并将
usage 字段标 unknown/lower-bound。

Tool identity：

```text
1. verified toolCallId
2. 仅在 source generation contract 证明 event ID 唯一表示一个 tool execution 时，
   作为 source-local fallback；不得承担 cross-channel alias
```

所有公开 `ingest_event_id` 仍通过 `RecordKey` 生成，不在 adapter 中手工 format。
具体 primary key、alias、field evidence、message chunk 和 retry 规则见
[Copilot 调用身份与多来源归并契约](copilot-call-contract.md)。

### 7.5 Coverage

| 情况 | 处理 |
| --- | --- |
| `turn_start` 有但没有 usage | `missing_usage` |
| 模型调用被 kill/crash 中断 | `interrupted_usage` |
| active session 尚未 shutdown | 不等于 selected units 全都 incomplete；禁止对整个 active source 使用 `--finalize`，按 selected unit 状态判断 coverage |
| 只有 cumulative checkpoint | `session_total_only` |
| 共享 session 在 Run 中途才开始 | `uncertain_run_boundary` |
| tool 只有 start，没有 completion | pending，finalize 后按 `unknown` 或声明 gap |
| 未知 runtime generation | refusal 或明确 `unknown` |

不得使用 session 总量反推出单个 Run 的用量，除非 Run 的边界与 session/start-shutdown 精确一致。

## 8. Copilot 多来源归并

同一 session 允许同时拥有：

```text
chat span
session.usage_record
assistant.message
session.shutdown
```

这些 evidence 不得各自写成独立 accounting source。reader 输出白名单
`CopilotObservation`，统一归并层选择 canonical call/tool fact：

```text
OTel reader  ─┐
journal      ├─> observation evidence ─> canonical Copilot merge
SDK reader   ─┘
```

同一个 public anchor 下的事实统一使用一个 canonical Copilot accounting source。
channel 名称只作为 evidence metadata，不改变 anchor namespace，也不能绕过
`anchor_source_conflict`。

### 8.1 Primary meter

第一版只允许每个原始 session anchor 在 data repository 内选择一个 primary meter。
不同 selected range、Run 或 worktree 不得重新选择：

- OTel primary：`chat` span 建立 call fact；
- journal primary：经过版本验证的 `session.usage_record` 建立 call fact；
- SDK primary：SDK controlled session 的 `apiCallId` 建立 call fact。

首次写入 canonical fact 时，同一事务原子登记：

```text
session anchor
canonical accounting source
primary meter kind
key scheme/generation
```

其他 worktree/Run 必须复用这份 registration。第二种 primary 返回
`copilot_primary_conflict`；不同 key scheme 返回 `copilot_primary_key_conflict`。

secondary 只可：

- corroborate 已确认 fact；
- 检测冲突；
- 在 field-refinement capability 开启后，补充 unknown 字段；
- 检测 missing call、late delivery 和 coverage gap。

secondary 不得增加 request count、usage delta 或新的 duplicate claim。

### 8.2 Refinement

兼容证据按《Copilot 调用身份与多来源归并契约》§8.3 比较字段约束；仅在证据
不相容时拒绝：

```text
unknown + lower bound >=N  -> lower bound >=N
lower bound >=10 + lower bound >=15 -> lower bound >=15
lower bound >=10 + exact 15 -> exact 15
exact 10 + exact 10 -> corroboration
exact 10 + lower bound >=15 -> conflict
exact 10 + exact 15 -> conflict
```

`null -> value` 只有开启 field-evidence refinement 后才允许；该能力基于不可变
field evidence 的确定性合并，不能：

- 重写历史行；
- 使用另一个 source key 生成第二条 request；
- 用 private cursor 作为唯一 field-evidence ledger。

projection 由完整 evidence set 确定，不使用本地到达顺序分配的 revision 作为事实身份。
requested model 与 resolved model 是两个字段，不能把二者不同当作同一字段冲突。

### 8.3 归并 ID 与 alias

cross-channel join 只可使用 generation contract 证明的强关联，例如一致的 `apiCallId`
或已验证的 usage/accounting mapping。

`interactionId`、message/event ID、时间、模型和 token tuple 只能排序或提出候选，不能
单独证明两条证据是同一次 call。消息 chunk 归并必须保留 API call 维度。

canonical key 发布后永久不变。迟到 strong ID 只写脱敏 alias；不能把原 trace/span key
重键为新的 API/accounting key。参与 dedup、ownership 或 coverage 的 alias 必须可从公开
记录重建。

### 8.4 冲突

以下情况必须拒绝整个 batch 或产生稳定的公开 conflict：

- 同一 native ID 的同一模型语义字段证据约束不兼容
- 同一 token 语义字段的证据约束不兼容
- 同一 tool ID 的状态冲突
- source range 重叠却 usage 增量不一致
- shutdown aggregate 小于 admitted deltas
- 一个 request 已被其他 Run claim
- one-to-one alias 实际连接到多个 calls
- 同一 session 试图登记第二种 primary meter 或 key scheme

requested model 与 resolved model 不同不属于该冲突。

错误码建议：

```text
conflicting_copilot_source
copilot_record_owned_by_other_run
copilot_reconciliation_mismatch
copilot_alias_conflict
```

“冲突时重新 preview”只是恢复流程，不能替代拒绝语义。公开 evidence、claim 和
validation 必须使不同到达顺序得到同一最终统计。

## 9. Watcher 与 App 接入

App/CLI 的本地文件通常不能由仓库 sandbox 内代码自动扫描。推荐新增一个运行在用户机器上的 watcher：

```text
art copilot watch --file <otel> --run <RUN>
```

作为 Copilot/Claude Code hook 单次触发时：

```text
art copilot watch --file <otel> --run <RUN> --hook
```

`--hook` 从 stdin 读取事件 JSON（接受 `sessionId` 与 Claude Code 的
`session_id`），校验它与 OTel 文件的 source session 一致，然后只执行一次采集。
不一致或文件尚无 chat span 时拒绝，避免把 hook 事件绑定到错误会话。

职责：

1. 只监控用户授权的 source file/session。
2. 对每个 canonical unit 的 start point 查询既有 Run ownership。
3. binding 缺失时只接受预先登记的 session/range-to-Run mapping 或显式 `--run`；
   不允许仅因 active Run 唯一就归属。
4. 校验 cwd、repository、session、task boundary 和 primary meter。
5. 原子提交 public ownership/fact/claim 后才推进 private source cursor。
6. 执行增量 preview/import。
7. 出错时停止当前 session 的继续导入。

迟到 batch 不允许根据“导入时的 active Run”重新归属。Run A 的 unit 在 Run B 已
active 时才写入，仍必须属于 A；如果整条 call 第一次到达时没有 binding，也必须拒绝
或使用预登记 mapping/显式 `--run`，而不是将 unit 写进 B。

cursor 还不能越过未完成 pending evidence；见契约 §15.1 的 pending watermark 恢复规则。

watcher 不得：

- 从 prompt 自动创建 task
- 从 branch 名自动创建 issue
- 自动 start Run
- 自动 end Run
- 自动 publish
- 读取未关联 session

本地私有 state 可以保存：

```text
session anchor
source file
unit start identity -> run ID
source cursor
last imported native IDs
runtime generation
primary meter
```

binding 的权威 owner 仍必须存在于公开 fact/claim 中。cursor 或 watcher binding 可加速
查找，但删除后不能改变已承诺的统计或 ownership。

不保存：

```text
prompt
response
tool args
tool result
absolute file content
account/token
```

## 10. OTel 部署

### 10.1 本地文件模式

Copilot：

```text
COPILOT_OTEL_ENABLED=true
COPILOT_OTEL_EXPORTER_TYPE=file
COPILOT_OTEL_FILE_EXPORTER_PATH=<private-path>\copilot-otel.jsonl
OTEL_INSTRUMENTATION_GENAI_CAPTURE_CONTENT=NO_CONTENT
```

建议目录：

```text
~/.art/otel/claude/
~/.art/otel/copilot/
```

### 10.2 企业 Collector

```json
{
  "telemetry": {
    "enabled": true,
    "endpoint": "https://otel-collector.example.com",
    "protocol": "http/protobuf",
    "capture": {
      "identity": false,
      "prompts": false,
      "responses": false,
      "toolArguments": false,
      "toolOutput": false,
      "policyDetail": false
    }
  }
}
```

OTLP HTTP endpoint 应优先使用 HTTPS。不要把未加密的 `http://localhost` collector 写成默认部署方案。

### 10.3 Collector routing

概念配置：

```yaml
routes:
  - match:
      service.name: claude-code
    output: claude-art.jsonl

  - match:
      service.name: claude-code-desktop
    output: claude-art.jsonl

  - match:
      service.name: github-copilot
    output: copilot-art.jsonl
```

Collector 应将不同产品输出到不同 sink，避免一个 adapter 接收 foreign source。

Collector 分流不等于所有文件输入都已经分流。官方 file exporter 可以把 traces、
metrics 或其他合法信号写入同一文件，配置还可能改变 service/scope 名称。adapter
contract 必须：

- 明确跳过或汇总不承担 request fact 的 signal；
- 对 foreign product 采用拒绝或由配置显式过滤；
- 支持经过验证的自定义 service/scope binding；
- 支持文件轮转，并按 source batch 而非 file name 建立 cursor。

## 11. CLI / ACP / SDK

### 11.1 CLI

推荐对 `copilot -p` 和 interactive CLI 提前启用 OTel。

不将 `--output-format json` 终态 `result.usage` 作为完整 token source，因为 OTel 和 session event 可以提供更完整字段。

### 11.2 ACP

ACP 适合驱动 session，不建议作为唯一 telemetry contract。

ACP mode 的 session lifecycle、indexing、hook timing 和 OTel coverage 必须分别验证。已有 ACP 行为不应自动视为与普通 CLI `-p` 完全一致。

### 11.3 SDK

只适用于 ART/集成应用创建或控制的 session：

```text
prepare session
  -> subscribe before start
  -> collect assistant.usage
  -> collect assistant.message and tool events
  -> persist private checkpoint
  -> reconcile with OTel
  -> query getMetrics only at final reconciliation
```

存在时必须捕获；字段缺失时按 supported generation 的 completeness 规则降级，而不是
将“字段 optional”解释为整条调用失败：

- event ID
- `agentId`
- model
- `apiCallId`
- `providerCallId`
- input/output/cache/reasoning tokens
- initiator
- duration
- parent tool call
- `logicalRequestId`
- `attemptIndex` / `retryIndex`
- `chunkIndex` / `chunkCount`

Rust SDK 建议使用 `prepare_session` 提前订阅，避免错过 session create/resume 阶段的事件。

SDK 不能安全附着到一个已经运行的 Copilot App session。现有 App session 走 OTel 或 session event adapter。

## 12. Hooks、Skill 与 Plugin

### 12.1 Hook 定位

Hook 仅作为触发器：

| Hook | ART 用法 |
| --- | --- |
| `sessionStart` | 建立 private session/worktree 关联 |
| `agentStop` | 触发增量 preview |
| `sessionEnd` | 提示 final import |
| `notification` | 可选 watcher wake-up |

不要用 Hook payload 作为主要数据源：

- prompt hook 包含 prompt
- preToolUse 包含 arguments
- postToolUse 包含 result
- tool hook 缺少稳定 tool call ID，难以幂等 join

Hook 不得自动 publish。Hook 失败不得改变 Agent 本身的业务结果。

### 12.2 Skill

现有 `agent-run-tracker` Skill 负责：

- 检查能力
- 判断授权
- start/resume Run
- 记录 source/session boundary
- preview
- import
- end
- validate
- publish authorization

### 12.3 Plugin

最终可打包为：

```text
art-copilot-plugin/
  plugin.json
  skills/
    agent-run-tracker/
  com.github.copilot/
    hooks/
      hooks.json
    agents/
      art-tracker.agent.md
```

Plugin 不自动创建数据，也不自动发布。

## 13. Cloud session

新增独立 source：

```text
copilot_cloud_task
```

Agent Tasks API 初期可读取：

- task/session ID
- state
- model
- branch/ref
- created/updated/completed
- `usage.type`
- `usage.amount`
- artifact

限制：

- 当前 API 不提供稳定的逐 event/token source contract
- `usage.amount` 位于 `sessions[].usage`，必须随 `usage.type` 保留原始量纲
- 不能把 amount 直接映射为 token 或 USD
- 不能复用 local events adapter
- 初期只能记录 aggregate/partial

| `usage.type` | `usage.amount` |
| --- | --- |
| `ai_credits` | nano units；显示 AI credits 时除以 1,000,000,000 |
| `premium_requests` | premium request 计费单位，可为分数 |

公开事实先保存 raw `type + amount`，换算只在 display/report 层进行。

Agent Tasks API 仍是 public preview。读取需要相应 Agent tasks repository permission；
capability contract 必须记录当前支持 user access token/fine-grained PAT，而不假设
GitHub App installation access token 可用。

若 session 由 SDK 直接创建并持续控制，可以订阅 live event；现有 App/Web cloud task 不应被推断为可以从本机获得相同事件。

企业 usage metrics API 只适合日级/用户级 reconciliation，不能替代 ART Run 记录。
如 GitHub 对特定部署提供其他 usage-records/streaming 能力，应作为独立 surface 单独
评审，不写成所有 cloud 用户普遍可用。

## 14. Rust 改动范围

### 14.1 新增文件

```text
src/adapters/otlp.rs
src/adapters/copilot_otel.rs
src/adapters/copilot_session.rs
src/adapters/copilot_cloud.rs
src/copilot_merge.rs
docs/copilot-call-contract.md
```

`src/adapters/otlp.rs` 只放通用逻辑：

- OTLP `AnyValue` decoding
- resource attributes
- scope attributes
- span/log/metric traversal
- timestamp normalization
- signal classification

不包含产品业务映射。`src/copilot_merge.rs` 负责 observations、canonical identity、
field refinement、Run ownership 和 coverage，不属于单一 reader。

### 14.2 修改文件

```text
src/adapters/mod.rs
src/adapters/claude_otlp.rs
src/schema.rs
src/identity.rs
src/rules.rs
src/write.rs
src/store.rs
src/coverage.rs
src/capabilities.rs
src/main.rs
src/usage.rs
src/redaction.rs
registry/data/harness-registry.json
```

实现设计必须逐项说明上述文件是否需要修改。若某层不改，也要证明现有 API 足以
承载 canonical source、field evidence、requested/resolved model、Run ownership 和 coverage
dimensions。

### 14.3 Identity

建议新增：

```rust
RecordKey::CopilotCall { ... }
RecordKey::CopilotCallEvidence { ... }
RecordKey::CopilotTool { ... }
RecordKey::CopilotObservation { ... }
```

Observation 可以保留 channel-specific replay evidence，但不可额外 claim request usage。
canonical call 的所有 field evidence 必须指向同一 entity ID，并通过现有 identity encoder，
不直接拼接字符串。

### 14.4 Usage semantics

在 `src/usage.rs` 为 Copilot sources 返回：

```rust
Semantics {
    input: Input::Subsets,
}
```

source 仍需验证：

```text
cache_read <= input
cache_write <= input
reasoning <= output
```

若源字段代表累计 snapshot，则使用现有 `CounterStreamKey`，不能伪装成 delta。

### 14.5 Schema / writer / projection

至少评估：

- requested model 与 resolved model 的独立字段；
- immutable field evidence 的 deterministic merge 语义；
- canonical entity 的 request count 投影；
- secondary evidence 的 corroboration，以及 refinement capability 开启前的拒绝规则；
- same anchor 下 channel evidence 与 canonical accounting source 的冲突规则；
- public primary-meter registration；
- public unit ownership claim；
- private source alias 与 public evidence 的 redaction；
- late-owned record 的 Run claim；
- 新 gap code 对 `has_declared_usage_gap`、coverage 与 report known/exact/lower-bound
  的影响；
- SQLite delete/rebuild 时 request、field evidence、ownership、alias 和 coverage 的一致重建。

不能仅新增 adapter，把归并顺序交给 writer 猜测。

## 15. 私有化与 redaction

ART adapter 必须使用字段白名单，而不是“先读全部 JSON 再删除敏感字段”。
raw JSON、完整 attribute map、模型消息、tool payload 不得进入 parse error、conflict
message、debug log、preview error 或 private checkpoint。

自由字符串字段也需要约束：

- tool name 只允许已验证的非内容标识；
- custom model name 保留必要原值，但不得从自由错误文本推断；
- `error.type` 可以保留为短类名，原始 message/stack 禁止输出；
- any-value maps 不得默认序列化到诊断；
- URL/query/header 不进入公开或 stderr。

公开记录禁止包含：

- user prompt
- assistant response
- summary/task_complete content
- tool arguments
- tool result
- stderr/stdout
- system/developer instructions
- absolute paths
- host/account/email
- token/secret
- raw error payload
- URL query/credential

`check_public_redaction` 仍作为最后防线。

Fixture 必须包含明显诱饵，并逐字段证明它们没有进入 preview/events/report。
成功路径和失败路径都要验证，包括 malformed JSON、conflicting duplicate 和
unsupported generation。

## 16. 测试策略

### 16.1 OTel fixtures

至少覆盖：

- main agent
- subagent
- nested/parallel subagents
- model change
- compaction
- successful tool
- failed/cancelled tool
- successful request
- failed request
- duplicate batch
- conflicting duplicate
- mixed Claude/Copilot OTLP
- active incomplete span
- trace + metric 同名
- cache/reasoning constraints
- content capture enabled 的恶意诱饵

### 16.2 Session event fixtures

至少覆盖：

- `session.usage_record`
- shutdown-only snapshot
- checkpoint-only active session
- resume
- `/clear`
- interrupted API call
- missing usage
- orphan tool
- same `usageId`
- conflicting `usageId`
- active unfinished tail
- no shutdown

### 16.3 Cross-source reconciliation

验证：

```text
OTel request count ≈ session usage records + explained gaps
```

必须拒绝：

- same native ID，model conflict
- same native ID，tokens conflict
- same tool ID，terminal state conflict
- same Run repeated usage
- aggregate 小于 admitted deltas

必须额外覆盖核心信任场景：

| 场景 | 必须结果 |
| --- | --- |
| OTel→journal 与 journal→OTel | 最终 request count、usage、ownership 一致 |
| 一个 interaction 内三次调用 | 仍计三次 |
| 一次调用拆成多个 assistant message | 只计一次，token 不重复 |
| logical request 有 retry attempts | 按有 accounting evidence 的 attempts 计数 |
| 一个 agent definition 两个并行 instance | instance relation 独立 |
| requested model ≠ resolved model | 合法；actual-model projection 使用 resolved |
| Run A 结束后 A 的 batch 才到达 | 仍属于 A |
| ART commit 后、cursor 更新前崩溃 | 重启重放不增加 usage |
| secondary 只补 unknown field，refinement capability 开启 | 只增加 field evidence，不增加 request |
| secondary 与 known field 矛盾 | 稳定 conflict 拒绝 |
| gap 表示可能缺少 call | report 的 request/usage exactness 同步降级 |
| SQLite、cursor 删除后重建 | 公开 JSONL 重建相同 fact/ownership |

## 17. Coverage 定义

Coverage 不能只由单个 `Completeness` 值推导。至少分开评价：

| 维度 | 问题 |
| --- | --- |
| call existence | 实际发生的 API calls 是否全部被观察 |
| field completeness | 每个字段是否 exact/lower-bound/missing |
| tool terminality | selected tool 是否 terminal |
| attribution | call 是否确定属于 Run/agent instance |
| delivery | source 是否可能仍迟到或丢失 |

公开 schema 若暂时继续使用 `Completeness + gap_reason`，每个 gap 必须映射到上述维度及
report projection；不能只增加一个字符串。

报告至少区分：

```text
observed request count
request count known complete
per-field exact / lower bound / missing
source delivery open / closed / unconfirmed
```

已观察 call 都真实，不等于所有 call 已观察。

### Complete

必须同时满足：

- task/source boundary 明确
- Run 对应的 session interval 可信
- selection 内 LLM call existence 有完备枚举证据
- selected calls 的报告字段满足各自 exact/lower-bound contract
- selected tools 都有 terminal state 或明确 cancellation
- 没有无法解释的 resume/crash gap
- 未从 shared session 中途无基线开始
- 没有 duplicate cross-source claim
- primary meter 对 selection 有支持范围内的完备交付/枚举证据

### Partial

适用：

- delivery completeness 无法证明
- interrupted call
- cumulative snapshot only
- selected unit 或 delivery 仍 open
- unknown tool result
- OTel 对部分 interval 未启用
- runtime version 缺少部分字段
- delivery unconfirmed，即使已收到记录都字段完整

### Unknown

适用：

- task boundary 无法确认
- source identity 不连续
- session generation 无法识别
- selection 的 work item ownership 无法证明

新 gap 在接入 `has_declared_usage_gap`/`coverage`/report 前不得使用。验收检查的是
request count、token exactness、lower bound、model attribution 和 Run tree coverage 的
实际变化，不只检查标签是否显示 `partial`。

source 已停止增长只关闭等待窗口，不证明历史 export 完整，也不自动撤销
`otel_delivery_unconfirmed`、missing call 或 attribution gap。

### Range、session 与 Run lifecycle

以下状态彼此独立：

```text
Copilot session lifecycle
selected unit lifecycle
source delivery lifecycle
ART Run lifecycle
```

session 仍在增长时，之前 Run 的 selected unit 可以被完成和回填；但 `--finalize`
仍只用于 source 已停止增长的情况。unit start point 决定 ownership，之后的
response/tool/usage 即使晚于 range upper bound 也沿用原 Run。

## 18. 实施阶段

### Phase 0：验证真实格式

已完成首个固定 generation 样本（GitHub Copilot CLI 1.0.125）：

- local file exporter 输出 flattened JSONL，混合 `span` 与 `metric`；
- `chat` span 同时带 trace/span ID、conversation ID、interaction ID、response ID
  与 token usage；
- 同一 invocation 中请求模型为 `auto`、实际模型为 resolved `response.model`；
- persisted `events.jsonl` 写入 `session.usage_record`，其 accounting
  `sourceSessionId + sequence + usageId` 与 assistant message `apiCallId` 对应；
- 同一样本中 OTel `response.id`、journal `usageId` 与 assistant `apiCallId`
  相同，interaction/message/event ID 各自不同；
- `session.usage_checkpoint` 与 `session.shutdown` 是 aggregate/reconciliation，
  不是逐 call delta；
- 第二个 1.0.125 工具样本证明：一个 interaction 可包含两个 chat call 与一个
  tool；`execute_tool` 具有 `gen_ai.tool.call.id`，并显式关联产生它的
  model call span/response；`UNSET + endTime + process.exit.code=0` 可判为成功；
- 脱敏 fixture 位于 `tests/fixtures/copilot-cli-1.0.125/`；`copilot-otel`
  inspect 只读，显式 ingest 生成 canonical OTel-primary facts；`copilot-session`
  inspect 只读，ingest 只做 OTel-primary reconciliation。

在 1.0.125 生成形态上补充以下 fixture（`tests/fixtures/copilot-cli-1.0.125/`）：

| fixture | 已固定行为 |
| --- | --- |
| `retry-otel.jsonl` | 一个 interaction 内两个 attempt；第二 attempt 带 `gen_ai.request.previous_response.id`；两个独立 response ID 计两次 |
| `chunk-session.jsonl` | 同一 `apiCallId` 的两条 assistant message（`chunkIndex/chunkCount`）只对应一个 accounting call |
| `subagent-otel.jsonl` | root 与 subagent `invoke_agent` 分开；agent definition 与 instance ID 各自独立 |
| `abort-otel.jsonl` | `github.copilot.cancelled=true` 判为 cancelled，不是 succeeded |
| `forward-session.jsonl` | 父容器 journal 中出现 child `sourceSessionId` 时，source session 与 evidence container 分开 |
| `lifecycle-session.jsonl` | `session.compaction/abort/resume/fork` 计入生命周期诊断，不改变 call 数 |
| `failed-otel.jsonl` | 已证明发出的失败调用无 usage 仍计一次 request，usage 未知 |

首次迟到观测由结构保证：`copilot-otel` 导入与 `copilot watch` 都强制显式
`--run`，reader 从不查询当前 active Run；没有预登记 binding 的整条迟到调用只能
落到显式指定的 Run。

这些 fixture 固定的是 1.0.125 的生成形态与 reader 判定，不代替 App、SDK 与真实
upstream 的 retry/forwarding/compaction 生产样本。

#### 1.0.125 生成物字段核对

以下核对基于本机安装的 `copilot-sdk/generated/session-events.d.ts` 与真实
`events.jsonl`/OTel 抓取，用于区分“已验证”与“候选”属性：

| 字段 | 位置 | 状态 |
| --- | --- | --- |
| `apiCallId`、`chunkIndex`、`chunkCount` | `AssistantMessageData` | 已验证（SDK 类型 + 真实 journal） |
| `sourceSessionId`、`usageId`、`sequence` | `UsageAccountingIdentity` | 已验证（SDK 类型 + 真实 journal） |
| `occurredAt` | event envelope | 已验证（SDK 类型：转发副本的原发生时间） |
| `agentId`、`agentName` | `subagent.*` 事件 | 已验证（SDK 类型；instance/definition 分离） |
| `apiCallIdFromUsageId` | `session.usage_record.data` | 已验证（真实 journal，SDK 类型未声明） |
| `gen_ai.request.previous_response.id` | chat span | 已验证（真实 OTel 抓取） |
| `process.exit.code`、`gen_ai.tool.call.id`、`github.copilot.model_call.*` | tool span | 已验证（真实 OTel 抓取） |
| `gen_ai.agent.name` | subagent `invoke_agent` span | 已验证（真实 App subagent 抓取：`explore`） |
| `gen_ai.agent.id` | invoke_agent span | 未出现：真实 App 的 root 与 subagent span 都不带；仅按可选读取 |
| `github.copilot.agent.instance_id`、`gen_ai.agent.instance.id` | invoke_agent/chat span | 未出现：真实 App 不发出，`agent_instances` 恒为 0 |
| `gen_ai.agent.description` | invoke_agent span | 未验证：runtime 中存在该键，真实 span 未发出 |
| `gen_ai.agent.invocation.root` | invoke_agent span | 已验证：root 为 `true`，subagent 直接省略该属性 |
| `gen_ai.transfer.target.name`、`gen_ai.transfer.mode` | `execute_tool task` span | 已验证：subagent 派发的显式关系 |
| `gen_ai.cancelled`、`github.copilot.cancelled` | span | 候选：真实 App 未出现，仅按可选读取 |

候选属性只在出现时计入诊断，不参与 canonical identity。subagent 的
`invoke_agent` span 位于独立 trace，其 `parentSpanId` 指向父会话的
`execute_tool task` span；`gen_ai.agent.name` 只用于登记 agent definition，
不参与 canonical call identity。

交付：

- [x] CLI fixture
- [x] ID/identity 基数表
- [x] requested/resolved model fixture
- [x] logical request / retry / message chunk fixture
- [x] source session forwarding fixture
- [x] failed call without usage fixture
- [x] pending restart fixture
- [x] abort/cancelled fixture
- [x] subagent instance/definition fixture
- [x] App 真实 subagent fixture——App 2.103.3 实测：subagent 的 `invoke_agent`
  span 名为 `invoke_agent <agent>`，位于独立 trace，`parentSpanId` 指向父会话的
  `execute_tool task`；只带 `gen_ai.agent.name`（如 `explore`）与
  `github.copilot.agent.type`，不带 `gen_ai.agent.id`、instance ID，也不带
  `gen_ai.agent.invocation.root`（root 才写 `true`）。`execute_tool task` 额外
  带 `gen_ai.transfer.target.name` 与 `gen_ai.transfer.mode`。固化样本见
  `tests/fixtures/copilot-app-1.0.126/subagent-otel.jsonl`
- [x] resume/fork/compaction lifecycle fixture
- [x] App local fixture（真实 App 采集）——App 本地 journal 与 OTel 均已用真实
  会话验证：journal `records=11544`、`usage_records=802`、`matched_api_call_ids=802`、
  `unmatched=0`、`usage_sequences_complete=true`；OTel 文件用 `copilot-otel` reader
  解析出 chat/tool/invoke_agent span 与完整 usage。显式导入成功写入
  `request_completed`、`tool_call_completed`、`copilot_primary`、
  `copilot_unit_ownership`、`copilot_field_evidence` 与 `copilot_call_alias`
- [ ] SDK fixture（SDK 控制 session）——**受环境限制**：bundled `copilot-sdk` 需要
  平台包 `@microsoft/copilot-sdk-win32-x64`，直接 `require` 时无法解析；需在完整
  npm 安装的 SDK 环境下采集
- [ ] Claude/Copilot mixed Collector fixture
- [ ] 真实 upstream retry/forwarding/compaction 生产样本

SDK 采集实测记录（1.0.125 bundled 包）：`CopilotClient` 要求
`mode: 'coding-agent' | 'empty'`，随后在 `start()` 阶段因无法解析平台包
`@microsoft/copilot-sdk-win32-x64` 失败。因此 SDK 路径的身份/事件基数尚未在本环境
验证；已确认的 journal/OTel 字段不因该失败而改变。

App 采集实测记录（Copilot App 2.103.3 / runtime 1.0.126-4）：

- App 会话 journal 位于 `~/.copilot/session-state/<session-id>/events.jsonl`，
  与 CLI 1.0.125 journal 同构：`session.usage_record` 的
  `usage.accounting.{sourceSessionId,sequence,usageId}`、
  `assistant.message.{apiCallId,chunkIndex,chunkCount}`、`subagent.*`、
  `session.shutdown.accountingSnapshot`；`sourceSessionId` 等于 session 目录名。
- 用现有 `copilot-session` reader 直接解析真实 App journal 成功（见上方交付项），
  说明 App 本地 journal 的**可见性与 OTel-primary 对账**不需要额外适配。
- App 的 canonical 记账需要 App 侧 OTel 出口；App 以 in-process 方式加载 runtime，
  runtime 直接读 `process.env` 的 `COPILOT_OTEL_*`/`OTEL_*`（设置
  `..._FILE_EXPORTER_PATH` 或 `..._ENDPOINT` 即自动启用），因此从带这些变量的
  shell 启动 App 即可采集；没有 UI/`settings.json` 配置键
- 实测（CLI 1.0.128，同一 `runtime.node`）：设置 `COPILOT_OTEL_ENABLED=true`、
  `COPILOT_OTEL_EXPORTER_TYPE=file`、`COPILOT_OTEL_FILE_EXPORTER_PATH=<tmp>` 后
  运行 `copilot -p`，生成 61,685 字节 / 68 行 JSONL，含 56 span + 12 metric
  （`session.timing.*` 等）；`copilot --version` 在 OTel 初始化前退出，不生成文件
- 真实 subagent 抓取（App 2.103.3 / runtime 1.0.126-4）：在 App 会话中派发一次
  `explore` 子代理后，OTel 文件新增 `subagent_invocations=1`、
  `agent_definitions=1`、`agent_instances=0`；subagent 的 `invoke_agent` span
  带 `gen_ai.agent.name=explore`，无 instance ID，且不带
  `gen_ai.agent.invocation.root`。runtime 二进制中存在 `gen_ai.agent.description`
  键，但真实 span 未发出，仍按未验证处理

验收：

- [x] 能稳定区分 logs/spans/metrics
- [x] `session.usage_record` generation 已确认
- [x] subagent/resume/compaction 行为已记录
- [x] `interactionId`、`messageId`、`apiCallId`、usage ID 的 role 与 cardinality 已固定
- [x] cross-channel evidence 有明确强/弱关联
- [x] 两种 arrival order 的 expected projection 相同
- [x] source session 与 evidence container 的映射已固定
- [x] primary meter 的完备枚举证据已记录，或明确只能报告 partial
- [x] App OTel 出口可配置（仅环境变量，无 UI）——App 以 in-process 方式加载
  `runtime.node`，runtime 直接读 `process.env` 的 `COPILOT_OTEL_*`/`OTEL_*`
  （设置 `COPILOT_OTEL_FILE_EXPORTER_PATH` 或 `OTEL_EXPORTER_OTLP_ENDPOINT`
  即自动启用）。实测 `copilot -p` 生成 56 span + 12 metric 的 JSONL；
  App 重启后同一文件被 `copilot-otel` reader 正确解析。没有 UI/`settings.json`
  配置键；从快捷方式启动的 App 不继承 shell 环境

### Phase 1：冻结 canonical contract

- 实现/评审 [Copilot 调用身份与多来源归并契约](copilot-call-contract.md)
- 确定 canonical accounting source
- 确定 call/tool/field-evidence identity
- 原子登记 session-level primary meter；首版禁止切换
- 确定 Run ownership binding
- 确定 public ownership/pending evidence
- 确定 field-level evidence merge
- 扩展 schema/rules/write/store/coverage 设计

当前实现已落地以下公开记录基础：

- `copilot_primary`：session anchor 的唯一 meter/key scheme registration；
- `copilot_unit_ownership`：unit start digest 到 ART Run 的公开 claim；
- `copilot_call_alias`：canonical call 与 session-scoped strong alias 的一对一关系；
- `copilot_field_evidence`：不可变 numeric/text field evidence；
- `copilot_session:<anchor>:call:<digest>`：canonical request 的 immutable
  `ingest_event_id`。

writer、validate、catalog claim 与 SQLite rebuild 已使用相同 record identity。
这些事件目前仍需由后续 reader 显式构造；inspect probe 不会写出。

验收：顺序变化、unknown-to-known refinement、迟到 evidence 与重建不会改变最终事实。

### Phase 2：Harness 与 OTLP infrastructure

- 登记 `github/copilot/cli`
- 提取 `otlp.rs`
- 让 Claude adapter 使用共享基础设施
- 保持 Claude 当前测试不回归

### Phase 3：`copilot_otel`

- [x] 解析 `invoke_agent` / `chat`
- [x] canonical request identity、primary registration 与 unit ownership
- [x] token/cache/reasoning
- subagent scope
- [x] verified `execute_tool`（`toolCallId` + explicit model call relation）
- [x] full-session preview/import
- replay idempotency

当前计模型 request 与 verified `execute_tool`；不从 `invoke_agent`
汇总推导工具。journal 的 `session.usage_record` 只做 reconciliation，不补计调用；
字段补全由公开 `copilot_field_evidence` 在 projection 中按 exact/lower-bound 合并。

### Phase 4：session event 回填

- [x] `session.usage_record` 与 OTel primary reconciliation
- `session.shutdown` reconciliation
- pending/active tail
- crash/resume
- 与 OTel conflict detection

### Phase 5：watcher 与 Skill/Plugin

- [x] `art copilot watch --file <otel> --run <RUN> [--once]`
- [x] private generation/cursor/pending state
- [x] session anchor → Run 预登记（显式 `--run`）
- [x] public ownership claim（复用显式 ingest 的 unit claim）
- [x] pending watermark：未完成 chat/tool 不发布，cursor 不越过最早 pending 证据
- [x] 文件轮转检测（generation fingerprint）
- [x] `--hook`：读取 Copilot/Claude Code hook JSON，校验 sessionId 后单次采集
- [x] Plugin packaging：`art copilot install-hooks` 生成 hook 配置文件

watcher 每次轮询重新解析当前文件并以公开 identity 幂等写入；私有状态只在提交成功后推进，并在重启后用于恢复 pending 边界。它从不读取当前 active Run 来决定历史归属。

#### Hook 分发

```sh
art --json copilot install-hooks \
  --otel-file <copilot-otel.jsonl> \
  --run <RUN_ID> \
  --event sessionEnd \
  [--event agentStop] \
  [--year-month YYYY-MM] [--data-repo PATH] [--repo NAME] \
  [--repo-hook | --output PATH] [--force]
```

- 默认写用户级 `$COPILOT_HOME/hooks/art-copilot.json`（`COPILOT_HOME` 未设时用
  `USERPROFILE`/`HOME` 下的 `.copilot`）。
- `--repo-hook` 写仓库级 `.github/hooks/art-copilot.json`（仓库钩子需先信任目录，
  且含机器相关路径，默认不推荐）。
- `--output <PATH>` 显式指定；`--print` 只输出 JSON 不写文件。
- 事件名按 `copilot help hooks` 校验（含 Claude Code 拼写），未知事件在任何写入前拒绝。
- 生成条目同时给出 `bash` 与 `powershell` 命令，`timeoutSec` 为 60；已有文件拒绝
  覆盖，除非 `--force`。
- hook 命令固定带 `--hook`，因此每次触发只做一次采集，且仍强制显式 `--run`。

### Phase 6：Cloud

- [x] `copilot_cloud_task` 只读解析
- [x] task/session 计数与终态/非终态区分
- [x] aggregate usage：保留 `ai_credits` nano 与 `premium_requests` milli 原始量纲
- [x] partial coverage：仅在全部 session 终态且有 usage 时为 `complete`
- [x] 不映射 token/USD，不写 ART event
- [ ] 实时 API 拉取（需要 Agent Tasks 读权限；本环境探针 404）
- [ ] artifact correlation（PR/branch）

## 能力发布门槛

| 能力 | 发布前必须冻结 |
| --- | --- |
| Phase 0 format probes | fixture scope、脱敏和 identifier cardinality；不生成可发布 facts |
| 显式 local ingest | session-level primary registration、immutable key、request existence/count、Run ownership、coverage |
| watcher | 上述 ingest 契约 + first-late ownership、public ownership claim、pending watermark/restart recovery |
| 自动跨来源 field completion | immutable field evidence、bounds merge、公开 alias、顺序无关 rebuild（已接入 projection；journal 调用仍只 reconciliation） |
| Cloud aggregate | raw usage unit、token permission、partial/task-scope 语义 |

因此 Phase 0 可以立即开始；实现 Agent 可以在 Phase 1 收敛契约，但不得先发布
`request_completed` facts，再等后续阶段补救去重和 ownership。

## 19. 验收标准

以下条件全部满足后，Copilot adapter 才可声明支持：

1. 同一 API call 最多形成一个计入统计的 request entity；可有多条 immutable evidence。
2. 同一 tool call 最多写一条 ART tool。
3. input/output/cache/reasoning 满足 subset invariants。
4. prompt、response、tool args/result、path、secret 不进入任何 ART event。
5. subagent usage 只归属于已证明的 Run tree。
6. compaction 被计作模型调用，不丢失。
7. interrupted call 不被假装完整，也不被静默填零。
8. shared session 的非本 Run 数据不进入 selected Run。
9. Claude adapter 继续只读取自己的 OTel logs。
10. Cloud aggregate 不被伪装成 per-call token。
11. interaction 和 assistant message chunk 不增加 request count。
12. requested model 与 resolved model 不被误判为冲突。
13. primary/secondary 到达顺序不改变最终 projection。
14. A 的 late batch 仍归 A，不归导入时的 active Run。
15. ART commit 后 cursor 更新前崩溃，重放不会增加 usage。
16. 同一 session 在不同 Run/worktree 选择不同 primary 时被拒绝。
17. failed call 没有 usage 仍按“存在计数、字段未知”表达。
18. forwarded child evidence 使用 source session，不双计。
19. first-late call 无 binding 时不归当前 active Run。
20. pending completion 跨 watcher restart 恢复。

## 20. 已批准决策

已批准并进入实施的基线：

1. Claude 与 Copilot **共用 Collector，不共用 adapter**。
2. collector 按 `service.name` 和 signal 分流，避免混合 JSONL。
3. **reader/source channel 不等于 accounting source**；所有 Copilot facts 走 canonical merge。
4. 每个原始 session 在 data repository 内原子登记一种 primary meter；首版不可切换。
5. canonical key 发布后永久不变；迟到 strong ID 只能成为 alias。
6. secondary 不生成独立计量事实；unknown-to-known refinement 只补 unknown 字段，不重键请求。
7. `interactionId`、message/event ID 和 tuple 不承担 call identity。
8. requested model 与 resolved model 分开保存。
9. Run ownership 由公开 unit-start binding/预登记决定，不由 watcher 当前 active Run 决定。
10. session events 作为回填和 reconciliation。
11. 不读取任何 content capture 字段。
12. SDK live collector 仅支持 SDK 自己创建的 session。
13. Hooks 只触发 watcher，不读取 prompt/tool payload。
14. Cloud 初期只支持 aggregate/partial。
15. 先实现显式 `ingest`，再实现 `watch`。
16. `github.copilot.nano_aiu` 第一期不输出；需要时只作为 raw reconciliation。

推荐实施优先级：

```text
Phase 0: real fixtures and identifier cardinality
Phase 1: canonical identity / merge / ownership / coverage contract
Phase 2: harness + shared OTLP infrastructure
Phase 3: copilot_otel
Phase 4: copilot_session_events
Phase 5: watcher + plugin
Phase 6: cloud aggregate
```

在对应能力门槛完成前，不应冻结其公开 Copilot record layout，也不应发布可用于评测的
request/model/token facts。首版维持 session-level primary、immutable key；secondary 不生成
独立计量事实，自动 refinement 只补 unknown 字段、按公开 evidence 确定性合并。

## 21. 参考资料

- [About the GitHub Copilot app](https://docs.github.com/en/copilot/concepts/agents/github-copilot-app)
- [About GitHub Copilot session data](https://docs.github.com/en/copilot/concepts/security-governance-and-network-settings/session-data)
- [OpenTelemetry reference](https://docs.github.com/en/copilot/reference/enterprise-administrators/opentelemetry-reference)
- [OpenTelemetry for agent monitoring](https://docs.github.com/en/copilot/concepts/enterprise/opentelemetry)
- [Streaming session events](https://docs.github.com/en/copilot/how-tos/copilot-sdk/features/streaming-events)
- [Usage and billing metrics](https://docs.github.com/en/copilot/how-tos/copilot-sdk/features/usage-and-billing)
- [GitHub Copilot hooks reference](https://docs.github.com/en/copilot/reference/hooks-reference)
- [REST API endpoints for agent tasks](https://docs.github.com/rest/agent-tasks/agent-tasks)
- [Copilot CLI ACP server](https://docs.github.com/en/copilot/reference/copilot-cli-reference/acp-server)
- [Claude Code observability](https://code.claude.com/docs/en/agent-sdk/observability)
- [Copilot SDK fixed review revision](https://github.com/microsoft/copilot-sdk/blob/82a54abc7323c0f443ba67f38e8e21edde40f70c/nodejs/src/generated/session-events.ts)
- [ART fixed review revision](https://github.com/illusion-tech/agent-run-tracker/commit/93842701e4249bd2d5c2fb855df7a3ca036e2610906ea95f9a4eacee604e01b6)
