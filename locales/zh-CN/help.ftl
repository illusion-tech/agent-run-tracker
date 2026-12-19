arg-registry-pricelist-date = 可选 UTC 日期（`YYYY-MM-DD`），解析该日生效的公开参考单价。
arg-registry-pricelist-model = 可选规范模型 ID，用于筛选或查询单条价格时间线。
arg-compact = 逐行显示带字段名的简洁摘要，适合 Agent 快速阅读。
arg-counter-start = 来源流的计数起点。
arg-data-repo = 公开或本地 JSONL 数据仓根目录（覆盖用户配置与 ART_DATA_REPO）。
arg-db = 经核实的专用 SQLite 缓存。
arg-file = 本机来源文件或数据库。
arg-harness = 执行框架与入口，例如 openai/codex/desktop。
arg-help = 显示帮助。
arg-ingest-antigravity-finalize = 将文件末尾仍缺少工具结果的 PLANNER_RESPONSE 视为已终结并落盘（仅用于确认不再增长的中断日志）。
arg-ingest-antigravity-from-step = 可选：按 PLANNER_RESPONSE 步号筛选，仅导入 step_index >= from_step 的请求及其关联工具组。
arg-ingest-antigravity-since-ms = 可选：按 PLANNER_RESPONSE.created_at_ms 筛选，仅导入 >= since_ms 的请求及其关联工具组（Unix 毫秒）。
arg-ingest-antigravity-source-anchor = 上游会话 ID。缺省取标准转录目录 brain/<conversation-id>/。只发布其摘要。
arg-ingest-antigravity-to-step = 可选：按 PLANNER_RESPONSE 步号筛选，仅导入 step_index <= to_step 的请求及其关联工具组（关联工具步号可越过上界）。
arg-ingest-antigravity-until-ms = 可选：按 PLANNER_RESPONSE.created_at_ms 筛选，仅导入 <= until_ms 的请求及其关联工具组（关联工具时间可越过上界）。
arg-ingest-capabilities-harness = 已登记的完整执行框架 ID，例如 minimax/minimax-code/desktop。
arg-ingest-claude-code-finalize = 仅用于已停止增长的会话转录。发布所有选中而未发布的消息、工具与无回复的请求尝试。缺少 came 的压缩请求仍待处理。
arg-ingest-claude-code-otel-finalize = 仅用于已停止增长的日志：以未知状态发布已接受而无结果的工具。请求未到达的工具仍不发布。
arg-ingest-claude-code-otel-since-ms = 可选：只导入 event.timestamp >= since_ms 的请求（Unix 毫秒，含边界）。工具随它声明的请求归属。
arg-ingest-claude-code-otel-source-anchor = 要导入的会话 session.id。文件含多个会话时必填。只发布其摘要。
arg-ingest-claude-code-otel-until-ms = 可选：只导入 event.timestamp <= until_ms 的请求（Unix 毫秒，含边界）。
arg-ingest-claude-code-since-ms = 只导入起点 >= since_ms 的请求（Unix 毫秒，含边界）。压缩请求以 sent 为起点，普通请求取 api-request 时间或消息最早记录的时间。回复、工具及其结果随起点归属。
arg-ingest-claude-code-source-anchor = 上游会话 ID。须与转录中的 sessionId 一致。只发布其摘要。
arg-ingest-claude-code-until-ms = 可选：只导入起点 <= until_ms 的请求（Unix 毫秒，含边界）。
arg-ingest-codex-execution-id = Codex CLI 执行实例标识。同一线程的每次 exec / exec resume 输出须各取一个稳定值。只发布其摘要。
arg-ingest-codex-finalize = 仅用于已停止增长的 Desktop 日志。以未知状态记录未返回的工具。
arg-ingest-codex-from-ordinal = Desktop 起始序号（含）。保留此前的上下文和累计基线。
arg-ingest-codex-source-anchor = 上游会话 ID。仅在日志不含会话 ID 时需要。只发布其摘要。
arg-ingest-codex-to-ordinal = Desktop 最后序号（含）。选中调用的结果可以晚于此序号。
arg-ingest-inspect-adapter = 与来源格式匹配的适配器。
arg-ingest-inspect-execution-id = Codex CLI 执行实例标识。
arg-ingest-inspect-finalize = 仅当来源已停止增长时使用，与导入保持一致。Codex CLI 不支持此选项。
arg-ingest-inspect-from-ordinal = Codex Desktop 起始序号（含）。
arg-ingest-inspect-from-seq = 可选：OpenCode 适配器按消息 seq 筛选 >= from_seq 的消息（含边界）。
arg-ingest-inspect-from-step = 可选：Antigravity 适配器按 PLANNER_RESPONSE 步号筛选 >= from_step 的请求组。
arg-ingest-inspect-harness = 原查询的执行框架入口。
arg-ingest-inspect-located-stdin = 读取 locate --json --local 结果，按独立提供的授权范围重新定位。
arg-ingest-inspect-producer-id = 预览使用的生产者 ID。
arg-ingest-inspect-run = 预览使用的 Run ID。
arg-ingest-inspect-sessions-root = 本次允许读取的本机绝对目录。
arg-ingest-inspect-since-ms = 可选：Antigravity 按 PLANNER_RESPONSE.created_at_ms、Claude Code 转录按请求起点、Claude Code OTel 日志按请求事件时间、MiniMax Code 按请求创建时刻、ZCode 按轮次起点筛选 >= since_ms 的请求。
arg-ingest-inspect-source-anchor = 上游会话 ID。ZCode、OpenCode 必填。多会话 Claude Code OTel 日志须指定会话，其他格式按来源说明提供。
arg-ingest-inspect-to-ordinal = Codex Desktop 最后序号（含）。
arg-ingest-inspect-to-seq = 可选：OpenCode 适配器按消息 seq 筛选 <= to_seq 的消息（含边界）。
arg-ingest-inspect-to-step = 可选：Antigravity 适配器按 PLANNER_RESPONSE 步号筛选 <= to_step 的请求组。
arg-ingest-inspect-until-ms = 可选：Antigravity 按 PLANNER_RESPONSE.created_at_ms、Claude Code 转录按请求起点、Claude Code OTel 日志按请求事件时间、MiniMax Code 按请求创建时刻、ZCode 按轮次起点筛选 <= until_ms 的请求。
arg-ingest-locate-harness = 已核实的执行框架规范 ID。
arg-ingest-locate-local = 唯一匹配时返回私有路径和复核信息。不要将结果写入共享日志。
arg-ingest-locate-sessions-root = 明确授权的本机会话根目录（绝对路径）。允许读取候选身份与目标文件。
arg-ingest-locate-source = capabilities 返回的精确来源名称。
arg-ingest-locate-source-anchor = 已独立核实的原生会话 ID。不能从文件名或时间推断。
arg-ingest-mcode-finalize = 仅用于已停止增长的会话日志：把已公告但还没有结果的工具调用也落盘。
arg-ingest-mcode-since-ms = 可选：只导入创建时刻 >= since_ms 的请求（Unix 毫秒，含边界）。该请求公告的工具调用随请求归属。
arg-ingest-mcode-source-anchor = 上游会话 ID。缺省取会话目录 manifest.json 的 sessionId。只做一致性校验，不参与身份，也不发布。
arg-ingest-mcode-until-ms = 可选：只导入创建时刻 <= until_ms 的请求（Unix 毫秒，含边界）。
arg-ingest-opencode-finalize = 仅用于已停止发送请求的会话：按现状发布在途消息与仍在运行的工具（后者按未知状态、不带时间落盘）。
arg-ingest-opencode-from-seq = 可选：按消息 seq 筛选 >= from_seq 的消息（含边界），其工具调用随消息走。
arg-ingest-opencode-source-anchor = 要导入的会话 ID（ses_…）。会话库存有用户的所有会话，必填。只发布其摘要。
arg-ingest-opencode-to-seq = 可选：按消息 seq 筛选 <= to_seq 的消息（含边界）。
arg-ingest-zcode-finalize = 仅用于已停止发送请求的会话：发布未结束轮次已有的记录，仍在运行的工具按未知状态、不带时间落盘。
arg-ingest-zcode-since-ms = 可选：按轮次起点（用户提示时间）筛选 >= since_ms 的整轮（Unix 毫秒，含边界）。轮内的请求与工具随轮次走。
arg-ingest-zcode-source-anchor = 要导入的会话 session.id。会话库存有用户的所有会话，必填。只发布其摘要。
arg-ingest-zcode-until-ms = 可选：按轮次起点筛选 <= until_ms 的整轮（Unix 毫秒，含边界）。
arg-init-data-repo = 默认 JSONL 数据仓根目录。
arg-init-db = 可选本地 SQLite 缓存路径。
arg-init-repo = 默认目标仓库名。
arg-json = 输出结构化 JSON，供 Agent 与脚本消费。
arg-lang = 界面语言。覆盖 ART_LANG，auto 使用系统首选语言。
arg-minify = 配合 --json 将完整报告输出为单行。
arg-minify-report = 仅用于 report，配合 --json 将完整报告输出为单行。
arg-model = 模型 ID，例如 minimax/MiniMax-M4。
arg-pretty = 分区显示报告，突出状态与覆盖缺口（默认）。
arg-producer-id = 生产者实例标识（缺省按采集源文件首次生成并持久化独立 prod_<ulid>，重导自动沿用）。
arg-publish-auto-merge = 开出或复用 PR 后，在其头部仍是本次发布的提交时打开自动合并（仅 --via pr）。省略时，复用的 PR 保持原有的自动合并状态。
arg-publish-base-branch = 基线分支，缺省取远端的默认分支。
arg-publish-dry-run = 只列出将要发布的文件及其与基线的差异：不抓取、不建分支、不推送，基线取本地的远端跟踪分支。
arg-publish-merge-method = 自动合并的方式。数据仓有合并队列时可省略。
arg-publish-remote = 数据仓的远端名称。
arg-publish-run = 只发布这个 Run 的文件。
arg-publish-task = 发布关联该工作项的全部 Run 文件（含同时关联其他工作项的 Run），以及该工作项的 PR 与 Task 记录。
arg-publish-via = 发布方式：pr 推送本发布单位的分支并开 PR。push 直接推送到基线分支。
arg-quiet = 静默常规提示输出。
arg-repo = 目标业务仓库名（例如 laneflow），覆盖用户配置与 ART_REPO。
arg-report-breakdown-by = 独立分组方式。all 的四份分布不能相加。
arg-report-breakdown-same-clock = 已核实所有 Run 时钟可比，允许比较跨 Run 区间。
arg-report-compare-cohort = 本地版本化队列清单，包含分组和独立验收证据。
arg-report-links-run = 仅展示该 Run ID 的证据。
arg-report-links-same-clock = 确认不同 Run 的时钟可比。
arg-report-runs-failed-or-cancelled = 执行失败、取消或中止的 Run。
arg-report-runs-incomplete = 有效覆盖不完整或未知的 Run。
arg-report-runs-run = 完整 Run ID，精确匹配。
arg-run = Run ID，缺省取活动 Run。
arg-run-clear-ended-run-id = 必须与原工作树中的活动指针匹配。
arg-run-end-completeness = 采集完整度。
arg-run-end-gap-reason = 采集缺口原因（completeness 非 complete 时建议填写）。
arg-run-end-known-wait-ms = 已知等待耗时（毫秒，如审批/CI 等待）。
arg-run-end-run = 显式指定 Run ID（缺省取当前 worktree 活动 Run）。
arg-run-end-status = 终态。
arg-run-end-year-month = 原记录的年月分桶。显式 --run 未传月份时使用当前 UTC 月。
arg-run-link-commit-oid = 原始提交 OID（缺省取当前目录 Git HEAD）。
arg-run-link-commit-pr = 关联 PR 编号。
arg-run-link-commit-role = 关联角色（主运行作者或辅助贡献）。
arg-run-link-commit-run = 显式指定 Run ID（缺省取当前 worktree 活动 Run）。
arg-run-link-commit-year-month = 显式指定年月分桶（显式传 --run 时必填）。
arg-run-link-task-run = 显式指定 Run ID（缺省取当前 worktree 活动 Run）。
arg-run-link-task-task = 工作项 ID（如 gh:illusion-tech/laneflow#1742），可重复给出。
arg-run-link-task-year-month = 显式指定年月分桶（显式传 --run 时必填）。
arg-run-list-status = 按 Run 状态筛选。
arg-run-list-task = 按工作项 ID 筛选。
arg-run-restore-base-oid = 原起点提交 OID。
arg-run-restore-completeness = 采集完整度。
arg-run-restore-ended-at-ms = 原结束时间（Unix 毫秒），不得早于开始时间。
arg-run-restore-gap-reason = 采集缺口原因。
arg-run-restore-harness = 原 Harness 规范 ID。
arg-run-restore-harness-version = 原 Harness 版本号。
arg-run-restore-known-wait-ms = 原已知等待耗时（毫秒）。
arg-run-restore-parent = 原父 Run ID。
arg-run-restore-role = 原运行角色。
arg-run-restore-run = 原 Run ID。
arg-run-restore-started-at-ms = 原开始时间（Unix 毫秒）。
arg-run-restore-status = 原终态。
arg-run-restore-task = 原 Run 关联的工作项 ID，可重复给出，至少一个。
arg-run-restore-year-month = 原 Run 的年月分桶（YYYY-MM）。
arg-run-start-harness = 已登记 Harness 规范 ID（如 openai/codex/cli）。
arg-run-start-harness-version = Harness 版本号。
arg-run-start-parent = 可选父 Run ID（子 Agent 场景）。
arg-run-start-role = 运行角色。
arg-run-start-task = 关联工作项 ID（如 gh:illusion-tech/laneflow#1684），可重复给出。开工时没有的可之后用 run link-task 补充，结束前至少关联一个。
arg-run-start-year-month = 目标年月分桶（YYYY-MM，缺省按当前 UTC 日期计算）。
arg-sync-links-dry-run = 仅预览变更并显示摘要，不写入。
arg-sync-links-expect = 确认上次预览的结果摘要。证据变化时拒绝写入。
arg-sync-links-file = 本机 JSON 关联批次文件。
arg-sync-pr-first-review-passed = 首次独立评审是否通过。省略写入 null，需与返工轮次分别核实。
arg-sync-pr-git-repo = 目标业务 Git 仓库路径（缺省取当前目录）。
arg-sync-pr-main-range = 合入 main 后的提交范围（例如 main_before..main_after）。
arg-sync-pr-pr = PR 编号。
arg-sync-pr-pr-range = 最终入队 PR 分支范围（例如 base..pr-head）。
arg-sync-pr-rework-rounds = 已核实的评审返工轮次。省略写入 null，确认无返工时填 0。
arg-sync-pr-task = 关联的工作项 ID。
arg-sync-task-issue = Issue 编号。
arg-sync-task-note = 工作项结束记录的备注。
arg-sync-task-status = 工作项结束状态。
arg-sync-task-task = 工作项 ID。
arg-task-id = 工作项 ID，例如 gh:example/widget#42。
arg-validate-base = 再对照这个 Git 提交检查：其中已有的 Run 文件只能追加，已有的 Run 文件与 PR、Task 记录不能删除或移动。
arg-validate-root = 数据仓根目录。省略时依次取 --data-repo、非空 ART_DATA_REPO、用户默认值和当前目录。
arg-version = 显示版本。
arg-year-month = Run 所属年月（YYYY-MM）。
arguments = 参数
commands = 命令
default = 默认值
help-art = Agent Run Tracker — 采集、脱敏并按工作项核对 Agent 运行。
help-help = 显示当前命令或指定子命令的帮助。
help-ingest = 从 Harness 官方出口导入、归一化、脱敏并落盘事件。
help-ingest-antigravity = 导入 Antigravity 本地转录 JSONL（transcript_full.jsonl / transcript.jsonl）并幂等追加到对应 Run 文件。
help-ingest-capabilities = 查询此版本可读取的来源、参数及区间规则。只检查已登记的入口，不探测本机。
help-ingest-claude-code = 导入 Claude Code Desktop 或交互式终端 CLI 的会话转录。主文件、每个子代理文件和压缩文件 subagents/model-calls/calls.jsonl.record 需分别导入。
help-ingest-claude-code-otel = 导入 Claude Code 经 OpenTelemetry 导出的日志事件（本机 OTLP 接收端写出的 OTLP/JSON 行文件）并幂等追加到对应 Run 文件。
help-ingest-codex = 自动识别 Codex Desktop 原生 JSONL 与 CLI 事件流并幂等导入。
help-ingest-inspect = 预览所选区间的请求、模型、引擎版本、实际边界与脱敏结果，不落盘（dry-run）。
help-ingest-locate = 在明确授权的本机目录中按原生会话身份只读定位日志。默认不返回路径。
help-ingest-mcode = 导入 MiniMax Code 本地会话日志（会话目录下的 messages.jsonl）并幂等追加到对应 Run 文件。
help-ingest-opencode = 导入 OpenCode 本地会话库（<data-dir>/opencode.db，只读打开）并幂等追加到对应 Run 文件。
help-ingest-zcode = 导入 ZCode 本地会话库的用量表（<data-dir>/db/db.sqlite，只读打开）并幂等追加到对应 Run 文件。
help-init = 初始化本机默认配置（绑定默认数据仓路径与仓库名）。
help-new-id = 生成一个新的符合契约 §3.1 规范的 run_<26 位小写 ULID>。
help-publish = 把一个工作项或一个 Run 的记录发布到数据仓的远端：在临时 worktree 中对照远端基线校验后提交，再推送或开 PR。数据仓当前的工作树不变。
help-registry = 离线查询或校验执行框架与模型 ID，无需配置或数据仓。
help-registry-check = 只接受精确的已登记 ID。任一项不符合时报告所有输入并退出 2。
help-registry-lookup = 查找候选 ID 和各执行入口的适配器。请核对实际使用的入口和模型。
help-registry-pricelist = 查看内置公开参考单价表，或按规范模型与 UTC 日期查询有效单价。
help-report = 查看工作项、用量、耗时和覆盖率。
help-report-breakdown = 按维度解释单个工作项的 Token 投入、时间轴和已记录的评审返工。
help-report-compare = 对照同类工作项的验收、投入与交付时间。仅使用声明的截止快照。
help-report-doctor = 诊断采集不完整的运行、未解析 main_oid 的提交及缺少评审返工轮次的 PR。
help-report-links = 核对已关联的小计和依据。仅指定 Run 时展开可选请求引用。
help-report-runs = 读取工作项内所有命中的 Run 明细。至少指定一个筛选条件，多条件取交集。
help-report-summary = 输出全局与按模型/档位分组的汇总统计。
help-report-task = 查看单个工作项的用量、耗时和覆盖率。
help-run = Run 生命周期管理（自动感知当前 Git worktree 的活动 Run）。
help-run-clear-ended = 只清理已结束的活动运行指针。核对指定 ID 和原记录，不写入终态。
help-run-end = 按原记录的起点结束 Run。隐式结束可复用已有终态并清理指针，显式 --run 保留指针。终态只记录 Run 如何结束，不含用量或成本。token 与估算成本用 art report task <TASK_ID> 查看，由各 Run 的记录汇总。
help-run-link-commit = 将提交关联到当前（或指定）Run。
help-run-link-task = 为当前（或指定）Run 追加关联工作项。只增不删：已关联的工作项不重复写入，Run 结束后拒绝新的关联。
help-run-list = 列出历史 Run（可按 task、status 过滤）。
help-run-restore = 按原身份重建一个已结束的 Run，用于从私有上游日志重新采集 ART 不再读取的旧记录。新建 Run 文件并写入给定的 run_started 与 run_ended，不读写工作树指针。文件已存在时拒绝。之后用 ingest --run 与 run link-commit --run 补齐请求与提交关联。
help-run-start = 在空闲 Git 工作树中写入 run_started 并激活新 Run，拒绝覆盖已有指针。
help-run-status = 查看当前 worktree 的活动 Run 上下文。
help-sync = 与 Git / PR / 本地 SQLite 缓存同步。
help-sync-links = 仅离线合并明确的修复、重试和验收关联。预览不会写入数据仓。
help-sync-pr = 对齐最终入队 PR 提交序列与合入 main 后的提交序列，写入 prs/<bucket>/pr-<n>.json。
help-sync-rebuild = 删除并从 JSONL 全量幂等重建本地 SQLite 索引缓存。
help-sync-task = 记录无 PR 的纯调研/评审 Task 闭环状态到 tasks/<bucket>/task-<n>.json。
help-validate = 校验公开 JSONL 数据仓的 Schema、文件名一致性、脱敏红线与幂等键唯一性。
help-version = 报告本次构建的版本、提交与来源，用于核对是否为锁定的版本。
inspect-safety = 请先核对日志访问权限和工作项区间。活动日志不要加 --finalize。
options = 选项
usage = 用法
values = 可选值
