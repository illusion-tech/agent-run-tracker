# Copilot 调用身份与多来源归并契约

状态：评审已通过，Phase 0 已开始并完成 CLI 1.0.125 首个真实样本；本文是身份、归属、归并与覆盖率的规范依据，具体 reader 仍按 generation 与能力门槛发布。

## 1. 目的

本文为 Copilot OTel、session journal 和 SDK live stream 定义一套共同的归并语义。
目标是：不同输入通道可以产生证据，但公开的 ART 数据中最多只有一个可计数的请求
事实、一个可计数的工具事实和一份稳定的 Run ownership。

实现不得把“从哪个文件读到”直接当作“ART 记账来源”。

## 2. 设计基线

ART 当前约束是：一个 public source anchor 下只能有一个 source 参与记账；不同 Run
之间的 claim 最多有一个 owner；公开 JSONL 必须支持顺序无关的重建和幂等重放。

因此 Copilot 输入通道按以下关系建模：

```text
OTel reader  ─┐
journal      ├─> Copilot observation evidence ─> canonical merge ─> ART fact
SDK reader   ─┘
```

OTel、journal 和 SDK 都是 observation channel，不是三份独立 usage。归并后统一写入
一个 canonical accounting source，例如：

```text
copilot_session
```

具体 source 名在实现时冻结，但必须满足：

- 同一 Copilot session 的所有可计数事实使用同一个 accounting source；
- reader/channel 信息不能通过改变 `source_anchor` 命名空间绕过单 source 保护；
- 公开事件的 provenance `source` 固定为 canonical Copilot accounting source；channel
  只能在 event payload/evidence metadata 中出现，不能改变 provenance source；
- evidence channel 不能让同一 call 形成重复 claim。

## 3. 核心术语

| 术语 | 定义 | 是否计入请求数 |
| --- | --- | --- |
| interaction | 一次用户请求或编排上下文 | 否 |
| turn | runtime 中一轮处理 | 否 |
| logical request | 一次应用层模型请求，可含 retry | 否 |
| API call attempt | 实际发出的一个 provider/model invocation | 是，当 supported generation 的 dispatch/call/span evidence 证明它后；usage 可以未知 |
| assistant message chunk | 一次 API response 的消息片段 | 否 |
| usage record | 一个 API call attempt 的记账证据 | 不直接增加请求数 |
| observation | 某个 reader 从某条原始信号提取的白名单证据 | 不直接增加请求数 |
| canonical Copilot fact | 归并后可被 ART projection 计数的事实 | 是 |
| agent definition | 可复用 agent 配置的定义 | 否 |
| agent instance | definition 的一次具体实例 | 否，承载关系 |
| agent invocation | 一个 instance 的一次执行 | 否，可作为 task/user invocation 边界 |
| tool execution | 一个稳定 `toolCallId` 的执行 | 是工具调用 |

Copilot ART request 的计数单位固定为 **被 dispatch/trace/accounting 证明的实际 API call
attempt**。
`turn_start/turn_end`、`logicalRequestId` 和 assistant message 都不是单独的请求计数单位。

调用存在性与 token knownness 分开：一个失败或中断但已证明发出的 call 可以形成
request fact，即使 usage 为 unknown。

## 4. 不变量

1. 一个 canonical call identity 最多产生一个计入统计的 request。
2. 一个 `toolCallId` 最多产生一个计入统计的 tool execution。
3. 同一 API call 的多个 assistant message chunk 不增加请求数。
4. interaction 可以包含多个 API calls，不能把 `interactionId` 当作 call ID。
5. retry attempt 只有在上游提供独立 attempt/call/usage evidence 时才单独计数。
6. `null` 到已知值的兼容补充不增加请求、usage delta 或第二个 call claim。
7. 同一语义字段的两个已知值冲突时拒绝；不同语义字段允许同时存在。
8. requested model 与 resolved model 是不同字段，不构成冲突。
9. 迟到 tool/result/usage 继续归属于其开始点已绑定的 Run。
10. active Run 只可在 source start evidence 实时到达时预先登记授权 mapping，绝不能在
    迟到 evidence 的读取阶段决定 owner。
11. 私有 cursor 不是唯一防重账本；公开 fact/claim 必须足以防重复。
12. 删除 SQLite cache 或 watcher state 后，公开 JSONL 必须重建相同统计。
13. evidence 的 raw ID、自由字段和错误正文不能进入错误消息或公开记录。
14. 一个原始 session anchor 在一个 data repository 内只登记一种 primary meter 和 key
    scheme，首版不支持 session 中途切换。
15. canonical call key 发布后永久不变；后到的 strong ID 只能成为 alias。
16. dispatch/call evidence 可以证明 request 存在；usage 证据只决定字段 knownness。

## 5. Observation 数据形态

reader 输出到归并层的内部结构应至少包含：

```text
CopilotObservation
  channel
  channel_record_id
  source_session_id
  evidence_session_id
  parent_invocation_id
  event_time
  received_time
  kind
  identifiers
  agent_context
  field_evidence
  terminal_state
  completeness_evidence
```

建议语义：

| 字段 | 说明 |
| --- | --- |
| `channel` | `otel`、`session_journal` 或 `sdk` |
| `channel_record_id` | reader 内稳定 identity，仅用于 channel replay |
| `source_session_id` | 原始产生调用/usage 的 session scope；决定 identity anchor |
| `evidence_session_id` | 当前 evidence 所在的 file/stream/session；只描述容器 |
| `parent_invocation_id` | parent/forwarding invocation；只用于关系和 Run 归属证据 |
| `event_time` | 原始事件发生时间；有 `occurredAt` 时优先使用 |
| `received_time` | evidence container 写入/接收/转发时间；不承担调用 start identity |
| `kind` | call、usage、message chunk、tool、agent lifecycle、aggregate |
| `identifiers` | 带 namespace 的 strong/weak alias |
| `agent_context` | definition/instance/invocation 的分离 ID |
| `field_evidence` | 字段值、source、knownness、recorded time、semantic name |
| `terminal_state` | pending、succeeded、failed、cancelled、unknown |
| `completeness_evidence` | delivery sequence、session phase、missing/late 信息 |

Observation 不应直接转换为 `EventPayload::RequestCompleted`。只有 canonical merge
返回 fact 或 refinement 时才能进入 ART writer。

### 5.1 Source session、evidence container 与 parent

以下概念不可互换：

| 概念 | 用途 |
| --- | --- |
| source session | 实际产生 call/usage 的原始 scope；生成 public source anchor 和 identity scope |
| evidence container | journal/file/stream 观察到记录的 session；只作为 channel delivery evidence |
| parent invocation / Run relation | child call 属于哪个 parent task/session、最终属于哪个 ART Run |

若调用实际来自 child session `C`，父 journal `P` 转发了其 evidence：

```text
source_session_id = C
evidence_session_id = P
parent_invocation_id = verified parent relationship
```

另一份来自 C 自身或 telemetry 的 evidence 必须仍映射到以 C 为作用域的同一 canonical
call，不能形成 `(P, C, U)` 和 `(C, C, U)` 两个独立 key。

Phase 0 未能稳定证明 `source_session_id` 的转发组合，应拒绝计量或只建立
observation/pending evidence。不得猜测 evidence container 就是 source session。

## 6. Identifier contract

每个 ID 必须带 namespace 和作用域。禁止建立一个全局 `preferred_id` 字符串而不声明
其语义。

| ID | 作用 | 可否单独作为 call identity |
| --- | --- | --- |
| `traceId + spanId` | 标识一个 OTel span observation | 仅 OTel primary，且按 supported generation 固定 |
| `spanId` alone | span-local | 否 |
| `responseId` / `apiCallId` | 同一模型调用的 API identity | 是，但只在 channel/generation 验证后使用 |
| `accounting.sourceSessionId + usageId` | accounting record identity | 是，但只在 journal generation 验证后使用 |
| `logicalRequestId` | 应用层逻辑请求分组 | 否；用于 attempt/retry 关联 |
| `attemptIndex` / `retryIndex` | 区分 logical request 的实际尝试 | 仅与 logical request/call evidence 联用 |
| `interactionId` | interaction 分组、关联校验 | **否** |
| `messageId` | assistant event/message chunk identity | **否**，除非 fixture 证明一对一 |
| event ID | event identity | 否 |
| `toolCallId` | tool execution identity | 是，适用于 tool |
| OTel span parent | trace hierarchy relation | 否 |
| timestamp + model + tokens | 弱校验 | 否 |

### 6.1 Phase 1 primary meter rules

第一版支持以下 primary meter：

| Primary | canonical key 候选 |
| --- | --- |
| OTel | `(source-session anchor, verified response/api-call ID)`；缺失时按 generation 使用 `(source-session anchor, traceId, spanId)` |
| session journal | `(source-session anchor, accounting sourceSessionId, accounting usageId)` |
| SDK live | `(source-session anchor, apiCallId)` |

Primary meter 只按 **原始 session anchor 在 data repository 内**登记，不按 Run、worktree、
文件或 selected range 重新选择。

首次产生 canonical accounting fact 时必须原子写入一个公开的 meter registration：

```text
session anchor
canonical Copilot accounting source
primary meter kind
key scheme/generation
```

该 registration 与 fact/claim 同一写事务提交。之后同一 data repository 的所有 Run、
worktree 和重叠选区必须复用同一 selection。若另一个 meter 先被扫描，它只能产生
corroboration 或 gap，不得生成第二个 canonical request。

首版不支持 session 内切换 primary。发生 runtime generation 或 key scheme 改变时：

- 对仍处于 phase 0/inspect 的 session 拒绝切换；
- 对已发布 session 产生 `copilot_primary_conflict`；
- 若 reader 试图为同一 anchor 使用不同 key scheme，也拒绝为
  `copilot_primary_key_conflict`；
- 后续版本如支持阶段切换，必须先定义公开 boundary、跨界 call ownership、旧/新
  key scheme 和迟到数据规则，不能用一次 reconciliation 代替。

每个 reader 必须通过 fixture 证明其 key：

- 同一次 API call 的所有 message chunks map 到同一个 key；
- 同一 interaction 的不同 calls 得到不同 key；
- retry attempt 是否共享或独立；
- resume 是否延续作用域；
- duplicate batch/replay 得到相同 key；
- 不同 session 不会碰撞。

未通过验证时，该 channel 只能 preview，不能作为 accounting source。

### 6.2 Cross-channel aliases

第二 channel 可以提供 alias，但无论匹配多强，都不得改变已发布的 primary call key：

1. primary 与 secondary 都各自已有 strong ID；
2. 存在直接关联字段，例如相同 `apiCallId`，或 generation contract 证明的映射；
3. 映射不是仅凭时间/model/token tuple 推断；
4. alias map 是一对一，不会连接不同 interaction 或 attempt。

`interactionId`、message/event ID 和 timestamp tuple 只能作为冲突检测或候选排序，不能
完成自动 merge。

已影响 merge、dedup、Run ownership 或 coverage 的 alias 必须以脱敏 evidence record 写入
公开事实，能够从 JSONL 重建。只用于 `inspect` 展示的候选 alias 可以留在私有状态。

## 7. Canonical ART identity

建议新增逻辑 identity：

```text
CopilotCall
  anchor: PublicAnchor
  call_digest: fixed canonical digest

CopilotCallEvidence
  call: CopilotCall
  evidence_digest: digest of stable channel record and semantic field

CopilotTool
  anchor: PublicAnchor
  tool_digest: digest of verified tool identity
```

`call_digest` 由 primary strong ID 与确定的 namespace 计算，不包含 producer、文件路径、
receiver arrival、模型、token 或 line number。

canonical call key 及其 request entity ID 一经发布永久不变。迟到的强 ID、response ID
或 accounting ID 只能生成 alias/relation，不得重键为新的 entity。原 key 的重放必须仍命中
同一 request。

已经参与正式 merge、dedup、ownership 或 coverage 的关联必须保存脱敏 alias/evidence
record，至少表达：

```text
channel
channel-specific ID digest
call entity ID
match kind
correlation time
```

不得公开 session ID、account ID 或 raw alias，除非 ID 本身已被验证为非敏感且现有
ART 规则允许。

primary key 在公开事实中应保存其 type/generation digest，使重放时无需依赖 watcher 的
“当前首选 meter”判断 identity。

## 8. 请求归并

### 8.1 Message chunk 归并

一个 API call 可能产生多个 assistant messages。合并规则：

1. `apiCallId` 相同的 message chunks 属于同一 call。
2. `chunkIndex/chunkCount` 用于判断消息完整度，不增加 call。
3. `outputTokens` 若是回放/context accounting 的共享值，只从 canonical usage evidence
   读取计费 token，不从每个 message 重复加总。
4. message content 不进入公开 fact。
5. 若 chunk 只有 message identity 没有 strong call alias，先保持 pending，不得各自生成
   request。

### 8.2 Retry 与 attempt

logical request 与 attempt 分开：

```text
logicalRequestId = group
attemptIndex / retryIndex = attempt ordering
apiCallId / usageId = actual emitted call evidence
```

第一版规则：

- 有经过验证的 dispatch/call/span evidence 且具有独立 identity 的 attempt 计入一次，
  即使 usage 缺失；
- 仅有 logical request 但没有 emitted call evidence，不增加 request；
- 同一 logical request 有多个 independent attempt evidence，分别计数，除非 runtime
  contract 明确说明其中一个是未发送的重试描述；
- unknown/retried attempt 计入 coverage gap，不猜测消失的 usage。

示例：

| Evidence | request count | usage |
| --- | ---: | --- |
| 已证明发出的失败 attempt、无 usage | 1 | unknown |
| 随后的独立成功 attempt、有 usage | 1 | disclosed fields |
| 只有 logical retry 描述、没有 dispatch evidence | 0 | 不推算 |

若某 channel 无法枚举失败 call，则 request count 只能是 lower bound/unknown；不能用
“所有 usage record 都已到”证明不存在无 usage 的 failed attempt。

### 8.3 字段合并

字段分为：

```text
required for counting
optional fact
reconciliation-only
private-only
```

值合并必须包含 exactness：

| 旧值 | 新证据 | 结果 |
| --- | --- | --- |
| unknown | unknown | unknown |
| unknown | lower bound `>=N` | lower bound |
| `>=N` | `>=M > N` | `>=M` |
| `>=N` | exact `M >= N` | exact `M` |
| exact `N` | `>=M <= N` | exact `N` |
| exact `N` | `>=M > N` | conflict |
| exact `N` | exact `M != N` | conflict |
| same semantic value | same semantic value | corroboration |

不同 semantic field 即使数值相同也分别合并。

跨 channel automatic field refinement 使用 immutable field evidence，而不是分配器本地的
单整数 revision：

- 每条 field evidence 有稳定 evidence ID、entity ID、field semantic、value/bound、knownness；
- 两个 worktree 可以独立写出兼容的不同字段 evidence；
- projection 通过确定性的 join/meet 得出 entity；
- 相同 evidence replay 不增加计数；
- evidence set 的不同读取顺序得到相同结果。

Projection snapshot 可以带 version，但该 version 不是公共事实身份，也不能因到达顺序
决定覆盖哪个并行证据。

若实现坚持 snapshot/linear revision，必须额外定义全局排序权威、base version、
并发控制、snapshot 必含字段与分支合并；否则不得发布该实现。

## 9. Usage facts

所有 token 字段同时表达：

```text
observed value
known lower bound
exactness
metric mode
coverage reason
```

Copilot 的 input/cache/output/reasoning 使用 subset 语义：

```text
cacheRead <= input
cacheWrite <= input
output includes reasoning
reasoning <= output
```

首版不声明 cache categories 构成 partition，也不从 `input - cache` 推导
`uncached_input_tokens`。只有 upstream 直接报告 uncached 时才可保存 exact。
归并层不得从缺失字段推零。

### 9.1 OTel + journal

OTel primary：

- `chat` span 建立 call fact。
- journal usage 默认是 corroboration/coverage evidence。
- field-refinement capability 启用后，verified compatible evidence 才可做 compatibility refinement。
- journal 不能重复 claim。

journal primary：

- `session.usage_record` 建立 call fact。
- OTel span 默认只作为 reconciliation/coverage evidence。
- field-refinement capability 启用后，verified compatible evidence 才可做 compatibility refinement。
- OTel 不得重复 claim。

若 primary channel 只记录 completed/usage-bearing calls，必须声明 dispatch existence
coverage，不得因为没有 missing usage record 就把 request count 标 exact。

同一 session 的 primary 选择在第一份 accounting fact 时原子登记，之后不可改变。
Phase 0/inspect 只能选择候选；不能替代公开 registration。

### 9.2 Cumulative aggregate

`session.shutdown`、root `invoke_agent`、usage checkpoint 和 metrics counter 只可用于：

- 校验；
- 证明缺失/迟到；
- session-level aggregate；
- counter baseline。

它们不能通过“总量 - 前值”自动拆成具体 Run/call，除非所有 counter stream 和 Run
boundary 都符合现有 cumulative snapshot contract。

## 10. Requested model 与 resolved model

以下是两个不同事实：

```text
requested_model
resolved_model
```

映射规则：

| Evidence | 存储 |
| --- | --- |
| `gen_ai.request.model` | requested model |
| `gen_ai.response.model` / verified response model | resolved model |
| session/journal model | 按 generation 映射到 requested 或 resolved |

ART projection 的 canonical actual-model report 优先使用 resolved model；resolved 缺失时
可以使用 requested model，但必须保留 evidence level 或其他可查询标记。

`auto`、router 名或模型别名不能被静默替换为实际模型。只有二者属于同一字段语义、且
同一 evidence generation 下值冲突时才拒绝。

同一 call 的 requested model 与 resolved model 不同属于合法状态。

## 11. Tool contract

Tool 的强 identity 是经过验证的 `toolCallId`。

规则：

1. 同一 `toolCallId` 的 start/complete 归并为一个 tool fact。
2. start 和 complete 顺序可能颠倒；归并层不能依赖到达顺序。
3. 没有 complete 的 active tool 是 pending，不生成误导性的 succeeded。
4. structured success/failure/cancel evidence 决定 terminal state。
5. OTel span 的 `UNSET` 不单独表示失败。
6. provider/server tool 和 client tool 是否属于 ART tool category，由 generation contract
   决定。

若 supported generation 不提供 `toolCallId`，只有满足以下全部条件时可以使用 event ID
fallback：

- 该 event 被证明唯一表示一个 tool execution；
- event ID 在 source generation 的相同 session scope 内不会因 retry/message chunk 复用；
- fallback 只属于该 source，不承担 cross-channel alias；
- 公开 source contract 说明该限制。

否则只记录 tool-related observation/coverage，不能伪造稳定 tool fact。

span parent 只证明 hierarchy，不自动证明 tool 属于某次 `chat`。tool-to-request 关联优先
使用显式 `toolCallId`、assistant `toolRequests`、API association 或 journal 证据。
不能仅因 tool span 是 chat 后面的 child 就绑定 request。

## 12. Agent hierarchy

必须分开标识：

| 层 | 典型 evidence |
| --- | --- |
| agent definition | OTel `gen_ai.agent.id/name`、agent config ID |
| agent instance | event envelope `agentId`、subagent instance ID |
| agent invocation | `invoke_agent` span、subagent lifecycle call |
| model call | call strong ID |
| tool execution | `toolCallId` |

不要把 agent definition ID 当作 instance ID；一个 definition 可以并行实例化多次。
第一期若不承诺完整 graph，则已有可靠 relation 时至少要：

- root vs subagent scope；
- instance-level digest；
- instance 与 parent invocation 的明确 relation；
- 每个 call/tool 的 instance attribution。

缺少 instance evidence 时不得生成 instance digest。可以保留 invocation-level relation、
`run_tree` scope 和 `instance_attribution=unknown`。

即使保留完整 instance 关系，也不自动为 subagent 创建 ART Run。ART Run 仍是用户批准的
工作单元；subagent 关系是 Run tree 之内的公开证据。

可能需要扩展 `schema.rs` 增加脱敏 relationship fields，但不能把关系塞进 `raw_usage`
或依赖自由 `tool_name`。

## 13. Terminal state contract

### 13.1 OTel span

判定输入：

- `startTimeUnixNano`
- `endTimeUnixNano`
- OTel `status.code`
- `error.type`
- `finish_reasons`
- cancel/abort evidence

建议规则：

| Evidence | state |
| --- | --- |
| 无 end time | pending |
| end time 存在 + explicit error | failed |
| end time 存在 + structured cancel | cancelled |
| end time 存在 + `status=OK` | succeeded |
| end time 存在 + `status=UNSET` + compatible finish reason | succeeded |
| end time 存在 + 无足够 terminal evidence | unknown |

OTel `UNSET` 不等于 pending，也不自动等于成功。

模型 `chat` span 的 finish reason 只能用于该 operation/generation。`execute_tool`
span 的成功/失败由 structured tool completion、span error/status 和 cancel evidence
判定，不要求或虚构模型 finish reason。

### 13.2 Session journal

优先使用结构化 terminal evidence，例如：

- usage record / assistant final completion；
- tool execution complete 的 success；
- structured abort/cancel；
- session error context。

自由 error message、summary 或 task_complete 文本不能单独决定状态。

## 14. Run ownership

ownership 的主键不是“当前 active Run”，而是开始点已绑定的 canonical unit。

建议持久化绑定：

```text
(session anchor, unit kind, unit start identity) -> Run ID
```

新 unit 到达时：

1. 读取 start-point evidence；
2. 在已存在 binding 中查找；
3. binding 不存在时，只接受在 start evidence 到达前已登记的 session/range-to-Run
   mapping，或用户显式 `--run`；
4. 在以上任一方式建立 ownership 时，公开写出 `CopilotUnitOwnership` claim；
5. claim/fact commit 成功后，后续 response、tool、usage 或 evidence 使用已有 binding。

首版 watcher 不在 evidence 读取阶段查询 active Run。`sessionStart`/unit start hook 可以
在调用或 batch 到达前建立 pre-registration；只有满足以下全部条件，才允许使用当时
active Run：

- start evidence 在 watcher 已运行且 source 已从队首读取时产生；
- watcher 能证明该 evidence 不是 backlog/rotated old file；
- start time 不早于 Run start；
- session/worktree/task mapping 在 Run start 前已授权；
- start evidence 与 authorized selection 显式关联。

该步骤产生的 public/private pre-registration 与后续 evidence 的 binding 是分开的。
任一条件不确定，读取 evidence 时要求显式 `--run`，不得再回查 active Run。

因此：

- Run A 结束后到达的 A batch 仍属于 A；
- Run B active 不改变已 bound unit 的 owner；
- binding 和预登记 mapping 都不存在时拒绝，即使只有一个 active Run；
- 已结束 Run 的迟到 fact 使用保存的 Run/年月回填，而非当前 Run。

初次建立 ownership 必须先成功写 ART claim，再推进 watcher cursor。

“整条调用第一次到达就已经迟到”与已有 binding 的迟到 result 是不同测试。前者没有
历史 start evidence，必须通过预登记 mapping 或 explicit `--run` 才能导入。

## 15. Source cursor

cursor 是私有性能状态，不是 accounting truth。

顺序：

```text
read batch
 -> merge and validate
 -> atomically stage ART facts
 -> commit data transaction
 -> then advance cursor
```

故障规则：

| 故障点 | 结果 |
| --- | --- |
| ART commit 前崩溃 | cursor 不变，重读 |
| ART commit 后、cursor 前崩溃 | cursor 旧，依公开 claim/evidence identity 去重重放 |
| cursor 丢失 | 从头扫描，公开 fact 防重并重建 |
| 数据 commit 失败 | cursor 不推进 |
| ownership binding 已存在但 file 变化 | 由 existing claim 拒绝或确认 |

cursor 可记录 file generation、byte/line offset 或 chunk position，但不进入公开 identity。

### 15.1 Pending evidence recovery

commit 后推进 cursor，不足以覆盖尚未成为 final fact 的 start/pending evidence。
watcher 采用以下规则之一，第一版选择“pending watermark 不越过”：

当前 `art copilot watch` 实现：

- 每轮重新解析当前文件，公开 identity 幂等写入；
- 未完成 chat/tool 不生成 final fact；
- 私有状态记录 generation、committed offset 与 earliest pending offset，只在提交成功后推进；
- 文件 generation 变化（轮转/截断）时重置 offset；
- 重启后重读文件并以公开 claim/evidence identity 去重，pending 证据在后续轮次完成。

```text
earliest_pending_offset
```

批次可以提交已完成 calls/tools，但 cursor 只能推进到最早未完成 evidence 之前。
重启时从该 watermark 重新读取 source，依公开 fact idempotently 跳过已完成记录，并用
之后的 completion 关闭 pending unit。

若文件已轮转，watcher 必须保存需要重读的 file generation 与 offset；不允许只记录
当时文件名。若仍保留在磁盘，重启后继续读取；若已删除且 pending 无法重建，记录
`pending_recovery_unavailable`，不得猜测归属或终态。

可选优化是持久化脱敏 pending manifest，但它必须与 cursor 同步写入，并接受提交/崩溃
测试；不得只留在进程内存。

## 16. Coverage contract

Coverage 至少分成五维：

| 维度 | 评价内容 |
| --- | --- |
| existence | 实际发生的 call 是否全部观察到 |
| field completeness | token/model/timing/tool 字段哪些已知 |
| attribution | 是否明确属于 Run/agent/interaction |
| terminality | selected unit 是否结束 |
| delivery | future/late evidence 是否仍可能改变结果 |

这里还要分开两个事实：

```text
observed request count       = 已证明并去重的 canonical calls
request count known complete = selection 内应有的 calls 已完整枚举
```

观测到的 call 都真实，不等于所有 call 都已观察到。

推荐内部状态不再只用一个 free-form gap string：

```text
CoverageState
  existence: known | lower_bound | unknown
  fields: per-field exact | lower_bound | missing
  attribution: exact | partial | unknown
  terminality: pending | terminal | unknown
  delivery: open | closed | unconfirmed
```

若公开 schema 仍使用 `Completeness + gap_reason`，每个新 gap 必须映射到 projection
行为，不能只显示为字符串。

首版最低报告约束：

| 结论 | 必需证据 |
| --- | --- |
| observed count | canonical call facts 和 dedup claim |
| request count exact | supported primary 对 selection 有完备枚举证据；secondary unresolved call 已反映到 gap |
| 字段 total exact | call coverage 完整，且每个 admitted call 的该字段 exact |
| observed token lower bound | 部分 call/字段 exact 或 proven lower bound，但 completeness 未证明 |
| source stopped growing | delivery 已关闭等待；不撤销历史 missing/late evidence |

OTel generation 如果没有可证明的完备交付/枚举证据，可以支持导入并报告 partial。
不能为显示 Complete 推断所有 span 已到达。

必须在实现中判断：

- 是否影响 request count knownness；
- 是否影响 usage exactness；
- 是否影响 API duration exactness；
- 是否只影响 tool status；
- 是否影响模型归属；
- 是否影响 Run tree totals。

### 16.1 Known gap candidates

| gap | existence | usage | request count |
| --- | --- | --- | --- |
| `missing_usage` | call may be known | lower bound | call count may remain known |
| `missing_response_records` | unknown or incomplete | lower bound | unknown |
| `otel_delivery_unconfirmed` | unconfirmed | lower bound | unknown |
| `interrupted_usage` | one call known to start; attempt/usage incomplete | lower bound or unknown | call count must follow field-specific contract |
| `uncertain_run_boundary` | boundary unknown | attribution unknown | cannot claim exact Run count |
| `session_total_only` | calls not enumerated | aggregate only | unknown |
| `pending_delivery` | more evidence may arrive | provisional | provisional |

`interrupted_usage` 等新 gap 只有接入现有
`has_declared_usage_gap`/projection 逻辑后才可以使用；否则不得假定 report 自动把
usage 变为 unknown。

## 17. Session lifecycle vs Run lifecycle

以下状态彼此独立：

```text
Copilot session lifecycle
selected unit lifecycle
evidence delivery lifecycle
ART Run lifecycle
```

一个 session 仍在增长，不意味着已结束 Run 的早期 selected unit 不可导入，也不意味着
Run 可以 finalize 整个 session。

contract 要求：

- `--finalize` 保持 ART 当前语义：相应 source 已停止增长；
- selected unit 持有 late records 即使时间晚于 range upper bound；
- Run end 与 source finalization 分开；
- 结束 Run 时必须根据 selected units 声明 coverage；
- session 后续产生的 unit 不得因 active Run 变化而回填旧 Run。

扩展 range-level finalization 是单独功能，需要另外定义 close marker、pending
reopen 和后续 late evidence；不得在现有 `--finalize` 上隐式改名。

## 18. Public rebuild and determinism

公开事实必须足以从任意到达顺序重建：

1. canonical call/tool entity；
2. immutable evidence records 与 field-level deterministic merge；
3. primary meter registration、Run claim/ownership；
4. terminal state；
5. requested/resolved model；
6. usage exactness 与 gap；
7. agent relation。

`art validate` 与 SQLite rebuild 应用同一 deterministic projection：

- field evidence merge 不依赖 source file arrival order；
- duplicate evidence 不增加 count；
- unknown-to-known refinement 只提升 knowledge；
- conflict 产生稳定 validation code；
- private cursor 删除不改变 projection。

“任意到达顺序”保证适用于同一公开 evidence set 的不同读取/重放顺序，以及合法
baseline 加 suffix。它不声称缺少必要 prefix/evidence 的截断集合仍能重建相同 fact。

## 19. Schema impact

仅新增 reader 和 adapter 不足以实现本契约。Phase 1 必须评估以下现有层：

```text
schema.rs
identity.rs
rules.rs
write.rs
store.rs
coverage.rs
redaction.rs
catalog.rs / cache layout
```

候选新增能力：

- Copilot canonical call/evidence identity；
- immutable Copilot field evidence；
- requested/resolved model 字段；
- primary meter registration event；
- public unit ownership event；
- 脱敏 agent instance/invocation relation；
- primary meter source metadata；
- 归并 alias/evidence；
- coverage dimension；
- cross-source claim semantics。

不要求一定修改每个文件；实现设计必须逐项说明为何不需要，或给出具体改动。

当前公开实现使用以下 event payloads：

| Payload | Record identity | 公开作用 |
| --- | --- | --- |
| `copilot_primary` | `<anchor>:primary` | session-wide meter/key scheme 唯一登记 |
| `request_completed` + Copilot call key | `<anchor>:call:<call digest>` | 永久不变的 canonical request entity |
| `copilot_call_alias` | `<anchor>:alias:<alias digest>` | 强 alias 的一对一 mapping |
| `copilot_field_evidence` | `<anchor>:call:<call digest>:evidence:<evidence digest>` | immutable numeric/text evidence |
| `copilot_unit_ownership` | `<anchor>:unit:<unit digest>:ownership` | unit-to-Run public claim |

record ID、alias/evidence ID 和 unit ID 只保存固定前缀的摘要。`schema.rs`、
`rules.rs`、`write.rs`、`catalog.rs`、`store.rs` 和 redaction whitelist 共享同一
identity/claim 约束；SQLite 只索引公开事实，不是唯一防重状态。

`art ingest copilot-session` 当前只允许 against 已存在的 OTel primary 做
reconciliation。它读取同一 source anchor 的所有公开 Run facts，要求支持
generation 的 accounting usage ID 对应 canonical request 或公开 response alias；
若 secondary 发现未解释调用则拒绝，且命令固定写入 0 个事件。

## 20. Minimal first release

为控制风险，推荐第一版限制为：

```text
one session
one immutable session-level primary meter
one Run binding policy
secondary channels reconcile only
no automatic field completion across channels
pending watermark before cursor advance
no cloud per-call evidence
```

只在以下条件全部完成后开放自动 cross-source refinement：

- canonical identity 已被 fixture 证明；
- 每个 field evidence 有 stable ID 和 deterministic bounds merge；
- primary/secondary 到达顺序产生相同 projection；
- public JSONL 能重建 ownership/aliases/coverage；
- ART 的 one-source/claim 保护仍成立。

primary registration、immutable key、request existence/count、Run ownership 与 coverage
是首版显式 ingest 的发布门槛。pending recovery 是 watcher 门槛。field refinement 是
单独门槛，其 projection 合并已实现：只提升 unknown/lower bound，不改变 canonical
identity、request 数或 Run ownership。

## 21. Required acceptance scenarios

| 场景 | 必须结果 |
| --- | --- |
| OTel→journal 与 journal→OTel | 同一最终 request/usage/owner |
| 同一 session 在不同 Run/worktree 选择不同 primary | 第二次拒绝或只 reconcile，不产生新 key |
| 一个 interaction 三次 call | 计三次 |
| 一次 call 拆成多个 assistant message | 计一次 |
| 一次 call 的 retry 产生多个 accounted attempts | 按 verified attempts 计数 |
| 已证明的 failed call 无 usage | 计 request，usage unknown |
| parent journal 转发 child call | source session 为 child；container 为 parent；不双计 |
| fallback 先用 trace/span，后得到 apiCallId | canonical key 不变，apiCallId 只写 alias |
| 同一 definition 两个并行 instance | instance relation 不合并 |
| requested model ≠ resolved model | 合法；actual model 使用 resolved |
| Run A 结束后 A 的 batch 才到达 | owner=A |
| X 整条调用首次到达时已迟到、无 binding | 要求预登记或显式 `--run`，不绑定当前 B |
| commit 后、cursor update 前崩溃 | 重放不增加 usage |
| tool start 已过 cursor、restart 后 completion 到达 | 由 pending watermark 重读并完成同一 tool |
| secondary 只补 unknown field，refinement capability 开启 | 不增加 request，field evidence 合并成功 |
| secondary 与 known field 矛盾 | 稳定 conflict 拒绝 |
| 两个兼容 field evidence 到达不同顺序 | entity 合并两个字段，不互相覆盖 |
| lower bound 与 exact token evidence 合并 | 按 bounds 规则提升，不误报冲突 |
| missing call gap | request/usage knownness 按 coverage 降级 |
| SQLite/private cursor 删除 | 公开 JSONL 重建相同统计 |
| one-source anchor constraint | Copilot channel 不绕过、也不触发自我冲突 |

## 22. Phase 0 deliverables

已完成的 CLI 1.0.125 baseline：

| 证据 | 已验证结果 |
| --- | --- |
| OTel file exporter | flattened JSONL 同文件可含 `span`/`metric` |
| OTel call identity | `chat` 同时提供 trace/span ID、`gen_ai.response.id`、conversation 与 interaction ID |
| persisted journal | `session.usage_record` 持久化，带 sourceSessionId/sequence/usageId |
| assistant correlation | `apiCallId` 与 journal usageId 对应 |
| cross-channel alias | 1.0.125 样本中 OTel response.id = journal usageId = assistant apiCallId |
| aggregate | `session.usage_checkpoint`、`session.shutdown` 为 aggregate/reconciliation |
| request cardinality | 一个 interaction/turn/message/usage record 对应一个实际 call；该结论仅对本 fixture，不推广到所有 turn/message |
| redacted fixture | `tests/fixtures/copilot-cli-1.0.125/` |

`art ingest inspect copilot-otel` 与 `art ingest inspect copilot-session` 输出脱敏
Phase 0 diagnostics，不生成 ART request、primary registration 或 claim。

在实现 reader 前固定：

1. App、CLI 和 SDK 的 runtime generation；
2. 每个 generation 的 OTel schema/field presence；
3. session journal 是否持久化 `session.usage_record`；
4. `apiCallId`、usage identity、logical request 与 message chunk 的基数；
5. retry/attempt 的实际语义；
6. subagent definition/instance/invocation IDs；
7. resume、compaction、abort、kill 的行为；
8. primary-source 选择与 cross-source alias 验证；
9. 无内容字段的 fixture；
10. source session、evidence container 与 parent forwarding 的基数；
11. first-late call 的 ownership 与 pending restart；
12. 顺序变化时的 expected projection；
13. 每个 primary 证明 complete request enumeration 的可用证据或明确 partial boundary。

Phase 0 未完成前，所有 reader 只允许 `inspect` 或 experimental capability，不能生成
可发布的 ART request facts。

## 23. Review basis

评审与现有实现依据：

- ART fixed commit `93842701e4249bd2d5c2fb855df7a3ca036e2610906ea95f9a4eacee604e01b6`
- Copilot SDK fixed commit `82a54abc7323c0f443ba67f38e8e21edde40f70c`
- 当前仓库 `docs/architecture.md` 的 one-source-per-anchor/claim contract
- 当前 `src/schema.rs`、`rules.rs`、`write.rs`、`store.rs`、`coverage.rs`
- [GitHub OpenTelemetry reference](https://docs.github.com/en/copilot/reference/enterprise-administrators/opentelemetry-reference)
- [Copilot usage and billing](https://docs.github.com/en/copilot/how-tos/copilot-sdk/features/usage-and-billing)
- [Streaming session events](https://docs.github.com/en/copilot/how-tos/copilot-sdk/features/streaming-events)
