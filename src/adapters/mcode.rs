//! MiniMax Code (MCode) 本地会话日志适配器
//! (adapter_version = "minimax-code-session-0.3")。
//!
//! 输入格式：MCode 运行时的会话目录
//! `<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<时间戳>-session_<id>/` 下的
//! messages.jsonl，每行一条消息；同目录的 manifest.json 给出该会话的
//! sessionId，即上游会话标识。
//!
//! 关键边界与不变量处理：
//! - 格式判定：按记录形状判定，不按角色白名单。每条记录带 message_id、
//!   turn_id 与 message，压缩摘要记录另带 history_artifact；角色只用于分派，
//!   因此 compactionSummary（压缩摘要）也是 MCode 记录，但它不产出任何记录。
//! - 未写完的末行：会话进行中时运行时可能正在写最后一行。该行没有换行结尾且
//!   不是合法 JSON 时，解析停在它之前并报告 incomplete_tail；--finalize 要求
//!   日志已停止增长，此时未写完的末行是错误。其余畸形行一律报错。
//! - 请求：assistant 消息即一次模型回复，带 usage 与 model。message.timestamp
//!   是这条助手消息对象创建的时刻，也就是请求发出的时刻：上游在创建对象之后才
//!   发送模型请求，成功完成后并不改写它。日志因此没有回复完成时间，ended_at_ms
//!   与 request_latency_ms 一律为 None 并声明 missing_request_end，绝不把创建
//!   时刻当成回复完成时刻。
//! - 终态与用量：`stop` 与 `toolUse` 是成功的回复，`error` 记为 failed，`aborted`
//!   记为 aborted，缺失或未知的停止原因记为 incomplete 并声明 unknown_stop_reason。
//!   非成功终态的计量不是最终值：用量可能晚于 responseId 才到达（OpenAI 兼容
//!   provider 先给出回复 ID），中断或失败时日志留下的可能是尚未计量的初值。
//!   因此精确值一律为 None，只把披露的值作为观测下界写进 observed_usage，并声明
//!   interrupted_usage_unknown。
//! - Token：usage.input 是未命中缓存的新增输入，与 usage.cacheRead、
//!   usage.cacheWrite 互不重叠；输入总量由三者相加得到，缺任何一项时总量保持
//!   None，绝不猜测。三个分量与总量的关系由 usage::Semantics::of 声明的
//!   Input::Partition 语义在投影中再校验一次。
//!   usage.totalTokens 是上游自己的总量口径（含缓存读、不含缓存写），只作为
//!   raw_usage 的原始数值保留。它与三个分量的关系在上游口径成立时（缓存写为零）
//!   交叉校验，不成立即失败（mcode_usage_semantics_mismatch）；缓存写非零或未知
//!   时该恒等式不成立，跳过校验并记录 upstream_total_unverifiable 缺口。
//! - 成本：MCode 订阅制，usage.cost 恒为 0，既不是实付账单也不是可公开的
//!   估算成本，因此 cost_usd 与 cost_basis 保持 None，raw_usage 也不
//!   收录上游的成本对象（公开记录只允许数值）。
//! - 模型与档位：raw_model_id 保留 message.model 原文（如 MiniMax-M4），
//!   不加厂商前缀、不改写；日志没有档位字段，三层 effort 一律为 None。
//! - 工具调用：assistant 消息 content[] 中的 toolCall 是调用公告，
//!   配对的 toolResult 消息给出结果。日志只记录结果写出的时刻，不记录调用
//!   真正发出的时刻：把请求创建时刻当成公告时刻会把模型生成时间算进工具耗时。
//!   因此 started_at_ms 一律为 None、ended_at_ms 取结果时刻，顶层工具记录带
//!   tool_announcement_time_unknown 缺口，不产出任何工具耗时。
//! - 编排子调用：toolResult.details.ptc.child_calls[] 记录父工具内部的子
//!   调用，以 parent_tool_call_id 关联父工具。子调用没有自己的时间戳，只记它
//!   属于哪个父工具与哪次请求，不参与工具耗时统计。
//! - 身份：ingest_event_id 锚定到上游自己的稳定 ID——请求用 responseId，工具用
//!   toolCallId，编排子调用用它自己的调用 ID（没有时用父工具的调用 ID 与序号）。
//!   会话 anchor 与承载记录的 message_id 都不参与身份：历史压缩会重新生成
//!   message_id，fork 继承的历史会换掉会话 anchor，两种情况下同一次回复与同一
//!   次工具调用仍然是同一条记录。产出请求的记录必须带 responseId，缺失即失败
//!   （missing_response_id）；同一 responseId 出现两次即失败
//!   （duplicate_response_id）。记录因此不发布 source_anchor 与
//!   native_message_id，fork 继承的历史才能与父会话判为同一条。
//! - 范围：--since-ms / --until-ms 按请求的创建时刻（message.timestamp）选择，
//!   含边界；工具与其结果随公告它的请求归属。带范围导入时请求缺少时间戳会让
//!   导入失败（missing_range_timestamp），绝不静默丢弃。
//! - 重复调用：同一个工具调用 ID 出现两次公告或两个结果时无法判断哪个是真的，
//!   静默取首条会丢掉证据，因此直接失败。
//! - 解析期即丢弃：正文、思考、toolCall.arguments、details 里的本机
//!   绝对路径、命令参数、stdout/stderr 一律不落盘。

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use crate::adapters::AnchorResolver;
use crate::identity::{MCODE_SESSION, McodePart, RecordKey};
use crate::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = MCODE_SESSION;
pub const ADAPTER_VERSION: &str = "minimax-code-session-0.3";
/// 记录声明的缺口：日志没有回复完成时间，投影不得用写入时刻回填。
pub const MISSING_REQUEST_END_GAP: &str = "missing_request_end";

/// 会话目录里的清单文件名：它给出该会话的上游会话 ID。
const MANIFEST: &str = "manifest.json";

/// 记录级键：MCode 会话日志的每条记录都带 message_id、turn_id 与 message；
/// 压缩摘要记录另带 history_artifact。
const RECORD_KEYS: [&str; 4] = ["message_id", "turn_id", "message", "history_artifact"];

/// 导入范围与尾部最终化的可选配置。
///
/// 过滤条件以请求的创建时刻（assistant 消息的时间戳）为选择单位：
/// 命中范围的请求连同它公告的工具调用与编排子调用作为整组一起导入，
/// 工具结果的时间可以越过上界。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct McodeFilter {
    /// 仅包含创建时刻 >= since_ms 的请求（含边界）。
    pub since_ms: Option<i64>,
    /// 仅包含创建时刻 <= until_ms 的请求（含边界）。
    pub until_ms: Option<i64>,
    /// 是否把已公告但还没有结果的工具调用也落盘（默认 false：日志可能仍在
    /// 增长，先暂缓提交；只在确认会话已中止时设为 true）。
    pub finalize: bool,
}

impl McodeFilter {
    fn bounded(&self) -> bool {
        self.since_ms.is_some() || self.until_ms.is_some()
    }

    /// 时刻 at_ms 是否落在选区内。没有范围时全部选中；有范围时缺时刻的记录
    /// 让导入失败，绝不静默丢弃。
    ///
    /// # Errors
    /// 带范围导入而记录没有时间戳时返回 missing_range_timestamp。
    fn selects(&self, at_ms: Option<i64>) -> Result<bool, String> {
        if !self.bounded() {
            return Ok(true);
        }
        let at = at_ms.ok_or(
            "带范围导入时，请求缺少创建时刻的时间戳，无法判断其所属范围 (missing_range_timestamp)",
        )?;
        Ok(self.since_ms.is_none_or(|since| at >= since)
            && self.until_ms.is_none_or(|until| at <= until))
    }
}

/// 一次导入尚未落盘的选择。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Pending {
    /// 已公告但还没有结果的工具调用。
    pub pending_tools: usize,
    /// 日志末尾有一行还没写完的记录，本次导入停在它之前。
    pub incomplete_tail: bool,
}

/// 一次导入发布的事件与仍未落盘的选择。
#[derive(Debug, Default)]
pub struct Parsed {
    pub events: Vec<EventEnvelope>,
    pub pending: Pending,
}

/// 日志里的一条记录。
struct Line {
    /// 记录在日志中的位置：非空记录的序号，从 1 起。只用于诊断，
    /// 记录身份由上游消息 ID 锚定。
    index: u64,
    /// 字节偏移，只用于诊断。
    at: usize,
    value: Value,
}

/// 上游 usage 的原始数值。
struct RawUsage {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    total_tokens: Option<u64>,
}

/// 助手消息公告的一次工具调用。
struct Announcement {
    id: String,
    name: String,
}

/// 工具结果里记录的一次编排子调用。
struct ChildCall {
    /// 上游给子调用自己的调用 ID：没有时不发布原生 ID。
    id: Option<String>,
    name: String,
    status: ToolStatus,
}

/// 一条助手消息：一次模型回复。
struct Assistant {
    /// 上游回复 ID：请求身份由它锚定，压缩重建后保持不变。
    response_id: String,
    /// 记录在日志中的位置：只用于诊断。
    index: u64,
    at_ms: Option<i64>,
    model: Option<String>,
    stop_reason: Option<String>,
    usage: Option<RawUsage>,
    calls: Vec<Announcement>,
}

/// 一条工具结果消息。
struct ToolResult {
    /// 记录在日志中的位置：只用于诊断。
    index: u64,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
    is_error: bool,
    at_ms: Option<i64>,
    children: Vec<ChildCall>,
}

/// 从会话目录的 manifest.json 读取上游会话 ID，并与 --source-anchor 核对。
///
/// # Errors
/// 清单中的会话 ID 与 --source-anchor 矛盾时返回 source_anchor_mismatch。
pub fn resolve_source_anchor(
    file: &Path,
    explicit: Option<&str>,
) -> Result<Option<String>, String> {
    let resolved = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let mut resolver = AnchorResolver::new(SOURCE_NAME, explicit);
    if let Some(native) = manifest_session_id(&resolved) {
        resolver.observe(&native)?;
        return Ok(Some(native));
    }
    Ok(explicit.map(str::to_owned))
}

/// 会话目录清单里的上游会话 ID。
fn manifest_session_id(file: &Path) -> Option<String> {
    let path = if file.file_name().is_some_and(|name| name == MANIFEST) {
        file.to_path_buf()
    } else {
        file.parent()?.join(MANIFEST)
    };
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// 解析一份 MCode 会话日志全文。
///
/// # Errors
/// As parse_mcode_jsonl_with_filter.
pub fn parse_mcode_jsonl(
    run_id: &str,
    producer_instance_id: &str,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
    parse_mcode_jsonl_with_filter(
        run_id,
        producer_instance_id,
        jsonl_content,
        &McodeFilter::default(),
    )
    .map(|parsed| parsed.events)
}

/// 按可选时间窗口过滤并解析 MCode 会话日志。
///
/// # Errors
/// 拒绝不是 JSONL 的输入、混有其他格式记录的文件、缺少上游回复 ID 的助手消息，
/// 以及归一化后自相矛盾的用量。
pub fn parse_mcode_jsonl_with_filter(
    run_id: &str,
    producer_instance_id: &str,
    jsonl_content: &str,
    filter: &McodeFilter,
) -> Result<Parsed, String> {
    let (lines, incomplete_tail) = parse_lines(jsonl_content, filter.finalize)?;
    if lines.is_empty() {
        return Ok(Parsed::default());
    }
    reject_foreign(&lines)?;
    let ctx = Context {
        run_id,
        producer_instance_id,
    };

    let mut assistants: Vec<Assistant> = Vec::new();
    let mut results: Vec<ToolResult> = Vec::new();
    // 上游回复 ID -> 首次出现的记录位置。同一 responseId 出现两次时无法判断哪一条
    // 是真的，静默取首条会丢掉证据，因此直接失败。
    let mut responses: HashMap<String, u64> = HashMap::new();
    // 记录身份由上游消息 ID 锚定：同一 message_id 出现两次时，内容完全相同
    // 就是同一条记录被写了两次，忽略后一次；内容不同则无法区分，直接失败。
    let mut seen: HashMap<String, (u64, String)> = HashMap::new();
    for line in &lines {
        let Some(message) = message_of(&line.value) else {
            continue;
        };
        let role = role_of(&line.value);
        // 只有这两种角色产出记录：assistant 给出请求与工具公告，
        // toolResult 给出结果。user、custom 与 compactionSummary 不产出记录。
        let produces = matches!(role, Some("assistant") | Some("toolResult"));
        let message_id = match message_id_of(&line.value, line.index) {
            Ok(id) => Some(id),
            Err(err) => {
                if produces {
                    return Err(err);
                }
                None
            }
        };
        if let Some(id) = &message_id {
            let canonical = serde_json::to_string(&line.value).unwrap_or_default();
            match seen.get(id) {
                Some((_, previous)) if previous == &canonical => continue,
                Some((first, _)) => {
                    return Err(format!(
                        "MCode 会话日志里同一个 message_id `{id}` 出现两条内容不同的记录：第 {first} 条与第 {} 条记录 (duplicate_message_id)",
                        line.index
                    ));
                }
                None => {
                    seen.insert(id.clone(), (line.index, canonical));
                }
            }
        }
        match role {
            Some("assistant") => {
                let response_id = response_id_of(message, line.index)?;
                if let Some(previous) = responses.insert(response_id.clone(), line.index) {
                    return Err(format!(
                        "MCode 会话日志里同一个 responseId `{response_id}` 出现两条记录：第 {previous} 条与第 {} 条记录 (duplicate_response_id)",
                        line.index
                    ));
                }
                assistants.push(Assistant::of(response_id, line.index, message));
            }
            Some("toolResult") => results.push(ToolResult::of(line.index, message)),
            _ => {}
        }
    }

    // 调用 ID -> 公告它的助手消息与它在公告中的序号。同一 ID 公告两次时
    // 无法判断哪一次是真的，静默取首条会丢掉证据，因此直接失败。
    let mut announced: HashMap<String, (u64, u64)> = HashMap::new();
    for assistant in &assistants {
        for (index, call) in assistant.calls.iter().enumerate() {
            let index = u64::try_from(index).unwrap_or(u64::MAX);
            if let Some((previous, _)) = announced.insert(call.id.clone(), (assistant.index, index))
            {
                return Err(format!(
                    "MCode 会话日志里同一个工具调用 ID 出现两次公告：第 {previous} 条与第 {} 条记录 (duplicate_tool_call_announcement)",
                    assistant.index
                ));
            }
        }
    }
    // 调用 ID -> 它的结果。同一 ID 出现两个结果时同样无法判断，直接失败。
    let mut result_of: HashMap<String, &ToolResult> = HashMap::new();
    for result in &results {
        if let Some(id) = &result.tool_call_id
            && let Some(previous) = result_of.insert(id.clone(), result)
        {
            return Err(format!(
                "MCode 会话日志里同一个工具调用 ID 出现两个结果：第 {} 条与第 {} 条记录 (duplicate_tool_result)",
                previous.index, result.index
            ));
        }
    }

    let mut events: Vec<EventEnvelope> = Vec::new();
    let mut pending = Pending::default();

    for assistant in &assistants {
        if !filter.selects(assistant.at_ms)? {
            continue;
        }
        let request_key = RecordKey::Mcode {
            native_id: assistant.response_id.clone(),
            part: McodePart::Request,
        };
        let request_id = request_key.entity(run_id);
        events.push(ctx.request(&request_key, assistant, &request_id)?);

        for call in &assistant.calls {
            let tool_key = RecordKey::Mcode {
                native_id: call.id.clone(),
                part: McodePart::Tool,
            };
            match result_of.get(&call.id) {
                Some(result) => {
                    events.push(ctx.tool(&tool_key, call, Some(result), Some(&request_id)));
                    let parent_id = tool_key.entity(run_id);
                    for (child_index, child) in result.children.iter().enumerate() {
                        let key = child_key(&call.id, child, child_index);
                        events.push(ctx.child(&key, child, &parent_id, Some(&request_id)));
                    }
                }
                None => {
                    // 日志可能仍在增长：结果还没写出来时暂缓这条工具调用，
                    // 免得重导时同一条记录的内容发生变化。
                    if filter.finalize {
                        events.push(ctx.tool(&tool_key, call, None, Some(&request_id)));
                    } else {
                        pending.pending_tools += 1;
                    }
                }
            }
        }
    }

    // 没有对应公告的工具结果：与公告过的工具用同一个键（上游调用 ID），其子调用挂在
    // 它下面。截断副本里的同一次调用因此不会变成第二条记录。
    for result in &results {
        let Some(id) = &result.tool_call_id else {
            continue;
        };
        if announced.contains_key(id) {
            continue;
        }
        if !filter.selects(result.at_ms)? {
            continue;
        }
        let tool_key = RecordKey::Mcode {
            native_id: id.clone(),
            part: McodePart::Tool,
        };
        events.push(
            ctx.tool(
                &tool_key,
                &Announcement {
                    id: id.clone(),
                    name: result
                        .tool_name
                        .clone()
                        .unwrap_or_else(|| "unknown_tool".to_owned()),
                },
                Some(result),
                None,
            ),
        );
        let parent_id = tool_key.entity(run_id);
        for (child_index, child) in result.children.iter().enumerate() {
            let key = child_key(id, child, child_index);
            events.push(ctx.child(&key, child, &parent_id, None));
        }
    }

    pending.incomplete_tail = incomplete_tail;
    Ok(Parsed { events, pending })
}

/// 上游回复 ID：请求身份由它锚定，缺失即失败。
///
/// # Errors
/// 助手消息没有非空的 responseId 时返回 missing_response_id。
fn response_id_of(message: &Value, index: u64) -> Result<String, String> {
    message
        .get("responseId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            format!(
                "MCode 会话日志第 {index} 条记录缺少上游回复 ID，无法确定请求身份 (missing_response_id)"
            )
        })
}

/// 编排子调用的身份：有上游自己的调用 ID 时由它锚定，否则由父工具的调用 ID 与它在
/// 结果里的序号锚定。
fn child_key(parent_call_id: &str, child: &ChildCall, index: usize) -> RecordKey {
    match &child.id {
        Some(id) => RecordKey::Mcode {
            native_id: id.clone(),
            part: McodePart::ChildTool,
        },
        None => RecordKey::Mcode {
            native_id: parent_call_id.to_owned(),
            part: McodePart::ChildToolAt {
                index: u64::try_from(index).unwrap_or(u64::MAX),
            },
        },
    }
}

/// 解析 JSONL 文本，给每条非空记录一个逻辑序号。
///
/// 会话进行中时，运行时可能正在写最后一行：那一行没有换行结尾，也不是合法 JSON。
/// 这样的末行不算畸形，解析停在它之前并报告未写完的尾部；--finalize 要求日志已
/// 停止增长，此时未写完的末行是错误。其余畸形行一律报错，且不回显输入。
fn parse_lines(content: &str, finalize: bool) -> Result<(Vec<Line>, bool), String> {
    let mut out: Vec<Line> = Vec::new();
    let mut offset = 0usize;
    for raw in content.split_inclusive('\n') {
        let at = offset;
        offset += raw.len();
        let trimmed = raw.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(value) => {
                let index = u64::try_from(out.len())
                    .unwrap_or(u64::MAX)
                    .saturating_add(1);
                out.push(Line { index, at, value });
            }
            Err(err) if err.is_eof() && !raw.ends_with('\n') => {
                // 末行还没写完：会话进行中时运行时可能正在写它。
                if finalize {
                    return Err(format!(
                        "MCode 会话日志偏移 {at} 有一行未写完的记录；--finalize 要求日志已停止增长 (incomplete_tail)"
                    ));
                }
                if out.is_empty() {
                    return Err(format!("MCode 会话日志 JSONL 偏移 {at} 格式无效: {err}"));
                }
                return Ok((out, true));
            }
            Err(err) => {
                return Err(format!("MCode 会话日志 JSONL 偏移 {at} 格式无效: {err}"));
            }
        }
    }
    Ok((out, false))
}

/// 每条记录都必须属于 MCode 会话日志。混有其他格式的记录是另一个日志，
/// 除非别的记录已经表明它是 MCode 会话日志。
fn reject_foreign(lines: &[Line]) -> Result<(), String> {
    let Some(foreign) = lines.iter().find(|line| !is_session_record(&line.value)) else {
        return Ok(());
    };
    let session = lines.iter().any(|line| is_session_record(&line.value));
    if session {
        Err(format!(
            "MCode 会话日志中混有其他格式的记录：偏移 {}（第 {} 条记录）不属于 MCode 会话日志 (mixed_mcode_records)",
            foreign.at, foreign.index
        ))
    } else {
        Err(format!(
            "不是 MCode 会话日志：偏移 {}（第 {} 条记录）不属于 MCode 会话日志；art 只读取 MCode 会话日志 (unsupported_mcode_log)",
            foreign.at, foreign.index
        ))
    }
}

/// 记录里的消息体。
fn message_of(value: &Value) -> Option<&Value> {
    value.get("message").filter(|message| message.is_object())
}

/// 记录的消息角色。
fn role_of(value: &Value) -> Option<&str> {
    message_of(value)?.get("role")?.as_str()
}

/// 这条记录是否属于 MCode 会话日志。
///
/// 判定按记录形状，不按角色：记录级键只能来自 MCode 的记录键，message 必须是一个
/// 带 role 的对象。角色只用于分派，所以压缩摘要记录（compactionSummary）也是 MCode
/// 记录，只是它不产出任何记录。message_id 是否可用由 message_id_of 单独判定，
/// 缺失时报 missing_message_id，而不是把它当成别的格式。
fn is_session_record(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if !object.keys().all(|key| RECORD_KEYS.contains(&key.as_str())) {
        return false;
    }
    message_of(value)
        .and_then(|message| message.get("role"))
        .is_some_and(Value::is_string)
}

/// 记录的上游消息 ID：记录身份由它锚定。
///
/// # Errors
/// 记录没有可用的 message_id 时返回 missing_message_id。
fn message_id_of(value: &Value, index: u64) -> Result<String, String> {
    value
        .get("message_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            format!(
                "MCode 会话日志第 {index} 条记录缺少 message_id，无法锚定它的身份 (missing_message_id)"
            )
        })
}

/// 消息上的 Unix 毫秒时间戳。
fn timestamp(message: &Value) -> Option<i64> {
    message.get("timestamp").and_then(Value::as_i64)
}

/// 上游 usage 的原始数值。
fn raw_usage(message: &Value) -> Option<RawUsage> {
    let usage = message.get("usage")?.as_object()?;
    let field = |name: &str| usage.get(name).and_then(Value::as_u64);
    Some(RawUsage {
        input: field("input"),
        output: field("output"),
        cache_read: field("cacheRead"),
        cache_write: field("cacheWrite"),
        total_tokens: field("totalTokens"),
    })
}

/// 助手消息公告的工具调用。参数 arguments 一律不读。
fn announcements(message: &Value) -> Vec<Announcement> {
    let Some(content) = message.get("content").and_then(Value::as_array) else {
        return Vec::new();
    };
    content
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("toolCall"))
        .filter_map(|block| {
            Some(Announcement {
                id: block.get("id")?.as_str()?.to_owned(),
                name: block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown_tool")
                    .to_owned(),
            })
        })
        .collect()
}

/// 工具结果里的编排子调用。参数 input 一律不读。
fn child_calls(message: &Value) -> Vec<ChildCall> {
    let Some(children) = message
        .get("details")
        .and_then(|details| details.get("ptc"))
        .and_then(|ptc| ptc.get("child_calls"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    children
        .iter()
        .map(|child| ChildCall {
            id: child
                .get("child_tool_call_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            name: child
                .get("tool_name")
                .and_then(Value::as_str)
                .unwrap_or("unknown_tool")
                .to_owned(),
            status: child_status(child),
        })
        .collect()
}

/// 子调用的结果状态：上游给出 status，也可能给出 is_error。
fn child_status(child: &Value) -> ToolStatus {
    let status = match child.get("status").and_then(Value::as_str) {
        Some("completed") | Some("succeeded") | Some("success") => ToolStatus::Succeeded,
        Some("failed") | Some("error") => ToolStatus::Failed,
        Some("cancelled") | Some("canceled") => ToolStatus::Cancelled,
        Some("timeout") | Some("timed_out") => ToolStatus::TimedOut,
        _ => ToolStatus::Unknown,
    };
    let failed = child
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if failed && status == ToolStatus::Succeeded {
        ToolStatus::Failed
    } else {
        status
    }
}

impl Assistant {
    fn of(response_id: String, index: u64, message: &Value) -> Self {
        Self {
            response_id,
            index,
            at_ms: timestamp(message),
            model: message
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned),
            stop_reason: message
                .get("stopReason")
                .and_then(Value::as_str)
                .map(str::to_owned),
            usage: raw_usage(message),
            calls: announcements(message),
        }
    }
}

impl ToolResult {
    fn of(index: u64, message: &Value) -> Self {
        Self {
            index,
            tool_call_id: message
                .get("toolCallId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            tool_name: message
                .get("toolName")
                .and_then(Value::as_str)
                .map(str::to_owned),
            is_error: message
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            at_ms: timestamp(message),
            children: child_calls(message),
        }
    }
}

/// 归一化上游用量：usage.input 是未命中缓存的新增输入，与缓存读、缓存写
/// 互不重叠，因此输入总量是三者之和；缺任何一项时总量保持 None，绝不猜测。
fn normalized_usage(raw: &RawUsage) -> NormalizedUsage {
    let input_tokens = match (raw.input, raw.cache_read, raw.cache_write) {
        (Some(input), Some(read), Some(write)) => input
            .checked_add(read)
            .and_then(|sum| sum.checked_add(write)),
        _ => None,
    };
    NormalizedUsage {
        input_tokens,
        uncached_input_tokens: raw.input,
        cache_read_input_tokens: raw.cache_read,
        cache_write_input_tokens: raw.cache_write,
        output_tokens: raw.output,
        // 日志有思考正文但没有思考 token 数，故 reasoning 保持 None。
        reasoning_output_tokens: None,
    }
}

/// 上游用量的原始数值，只含数值或 null。
fn raw_usage_value(raw: &RawUsage) -> Value {
    serde_json::json!({
        "input": raw.input,
        "output": raw.output,
        "cacheRead": raw.cache_read,
        "cacheWrite": raw.cache_write,
        "totalTokens": raw.total_tokens,
    })
}

/// 上游的停止原因：`stop` 与 `toolUse` 都是一次成功的回复，`error` 是失败的回复，
/// `aborted` 是被中断的回复。缺失或未知的停止原因都不算成功：日志没有说明这次
/// 回复怎么结束，记为 incomplete。
fn map_run_status(stop_reason: Option<&str>) -> RunStatus {
    match stop_reason {
        Some("stop") | Some("toolUse") => RunStatus::Succeeded,
        Some("error") => RunStatus::Failed,
        Some("aborted") => RunStatus::Aborted,
        _ => RunStatus::Incomplete,
    }
}

/// 交叉校验上游自己的总量口径。
///
/// MCode 的 totalTokens 是 input + output + cacheRead：它含缓存读、不含缓存写。
/// 因此只有缓存写为零时该恒等式才成立；缓存写非零或未知时无法核对，跳过校验
/// 并记录 upstream_total_unverifiable 缺口，绝不猜测上游的总量口径。
///
/// # Errors
/// 恒等式不成立时返回 mcode_usage_semantics_mismatch，不继续发布。
fn check_upstream_total(assistant: &Assistant) -> Result<Option<&'static str>, String> {
    let Some(raw) = &assistant.usage else {
        return Ok(None);
    };
    let Some(total) = raw.total_tokens else {
        return Ok(None);
    };
    if raw.cache_write.unwrap_or(0) != 0 {
        return Ok(Some("upstream_total_unverifiable"));
    }
    let (Some(input), Some(output), Some(cache_read)) = (raw.input, raw.output, raw.cache_read)
    else {
        return Ok(Some("upstream_total_unverifiable"));
    };
    let Some(sum) = input
        .checked_add(output)
        .and_then(|sum| sum.checked_add(cache_read))
    else {
        return Err(format!(
            "MCode 会话日志第 {} 条记录的用量溢出，无法核对上游总量 (mcode_usage_semantics_mismatch)",
            assistant.index
        ));
    };
    if sum == total {
        Ok(None)
    } else {
        Err(format!(
            "MCode 会话日志第 {} 条记录的用量与上游总量不符：totalTokens {total} 不等于 input + output + cacheRead {sum} (mcode_usage_semantics_mismatch)",
            assistant.index
        ))
    }
}

/// 工具类别的粗分类，只按工具名，不读任何参数。
fn classify_tool_category(name: &str) -> &'static str {
    match name {
        "run_code" | "bash" | "shell" | "run_command" => "shell_exec",
        "read" | "read_file" | "view_file" | "list_dir" => "file_read",
        "write" | "write_file" | "edit_file" => "file_write",
        "grep" | "glob" | "search" => "search",
        "web_fetch" | "web_search" => "web_fetch",
        "task" | "agent" | "spawn_agent" => "subagent_spawn",
        "skill" => "skill_load",
        _ => "mcode_tool",
    }
}

/// 一次导入的公共上下文。
struct Context<'a> {
    run_id: &'a str,
    producer_instance_id: &'a str,
}

impl Context<'_> {
    /// 记录的溯源信息。
    fn provenance(&self, completeness: Completeness, gap_reason: Option<String>) -> Provenance {
        Provenance {
            source: SOURCE_NAME.to_owned(),
            producer_instance_id: self.producer_instance_id.to_owned(),
            // 身份只由上游稳定 ID 决定，会话 anchor 不参与：不发布它，fork 继承的
            // 历史才能与父会话判为同一条记录，而不是两个互相矛盾的锚点。
            source_anchor: None,
            metric_mode: MetricMode::Delta,
            scope: MetricScope::RunSelf,
            completeness,
            gap_reason,
            adapter_version: ADAPTER_VERSION.to_owned(),
        }
    }
}

impl Context<'_> {
    /// 一次请求的记录：一条助手消息即一次模型回复。
    ///
    /// message.timestamp 是这条助手消息对象创建的时刻，也就是请求发出的时刻；
    /// 上游在成功完成后并不改写它，日志因此没有回复完成时间。started_at_ms 取
    /// 创建时刻，ended_at_ms 与 request_latency_ms 保持 None 并声明
    /// missing_request_end，绝不把创建时刻当成回复完成时刻。
    fn request(
        &self,
        key: &RecordKey,
        assistant: &Assistant,
        request_id: &str,
    ) -> Result<EventEnvelope, String> {
        let run_id = self.run_id;
        let disclosed = assistant
            .usage
            .as_ref()
            .map(normalized_usage)
            .unwrap_or_default();
        disclosed.validate_subset_invariants().map_err(|err| {
            format!(
                "MCode 会话日志第 {} 条记录的用量自相矛盾: {err}",
                assistant.index
            )
        })?;

        let mut gaps: Vec<&str> = Vec::new();
        gaps.push(MISSING_REQUEST_END_GAP);
        if assistant.at_ms.is_none() {
            gaps.push("missing_timestamp");
        }
        if assistant.usage.is_none() {
            gaps.push("missing_usage");
        }
        if let Some(gap) = check_upstream_total(assistant)? {
            gaps.push(gap);
        }
        let status = map_run_status(assistant.stop_reason.as_deref());
        if status == RunStatus::Incomplete {
            gaps.push("unknown_stop_reason");
        }
        // 非成功终态的计量不是最终值：用量可能晚于 responseId 才到达（OpenAI 兼容
        // provider 先给出回复 ID），中断或失败时日志留下的可能是尚未计量的初值。
        // 发布成精确值会把「尚未计量」说成「确定没有消耗」，因此精确值一律未知，
        // 只保留观测下界。
        let (usage, observed_usage) = if status == RunStatus::Succeeded {
            (disclosed.clone(), None)
        } else {
            if assistant.usage.is_some() {
                gaps.push("interrupted_usage_unknown");
            }
            let observed = assistant
                .usage
                .is_some()
                .then(|| Box::new(disclosed.clone()));
            (NormalizedUsage::default(), observed)
        };
        let raw_usage = assistant
            .usage
            .as_ref()
            .map(raw_usage_value)
            .filter(|value| !value.is_null());

        Ok(EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            // 请求由上游回复 ID 锚定；承载记录的消息 ID 不参与身份，也不发布，
            // 否则压缩重建后的同一次回复会被判成内容不一致的另一条记录。
            native_event_id: Some(assistant.response_id.clone()),
            run_id: run_id.to_owned(),
            recorded_at_ms: assistant.at_ms,
            payload: EventPayload::RequestCompleted {
                request_id: request_id.to_owned(),
                native_message_id: None,
                raw_model_id: assistant
                    .model
                    .clone()
                    .unwrap_or_else(|| crate::model::UNKNOWN.to_owned()),
                effort: EffortTriple {
                    configured_effort: None,
                    requested_effort: None,
                    reported_effort: None,
                },
                status,
                started_at_ms: assistant.at_ms,
                ended_at_ms: None,
                request_latency_ms: None,
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage,
                observed_usage,
                raw_usage: raw_usage.map(Box::new),
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: self.provenance(Completeness::Partial, Some(gaps.join(","))),
            },
        })
    }

    /// 一次工具调用的记录。
    ///
    /// ended_at_ms 是结果写出的时刻。日志不记录调用真正发出的时刻：把请求创建
    /// 时刻当成公告时刻会把模型生成时间算进工具耗时，因此 started_at_ms 一律为
    /// None，这条记录不产出任何工具耗时，并声明 tool_announcement_time_unknown。
    fn tool(
        &self,
        key: &RecordKey,
        call: &Announcement,
        result: Option<&ToolResult>,
        request_id: Option<&str>,
    ) -> EventEnvelope {
        let run_id = self.run_id;
        let (status, ended_at_ms, mut gaps) = match result {
            Some(result) => (
                if result.is_error {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Succeeded
                },
                result.at_ms,
                vec!["tool_announcement_time_unknown"],
            ),
            None => (ToolStatus::Unknown, None, vec!["missing_tool_result"]),
        };
        if result.is_some() && ended_at_ms.is_none() {
            gaps.push("missing_timestamp");
        }
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(call.id.clone()),
            run_id: run_id.to_owned(),
            recorded_at_ms: ended_at_ms,
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: key.entity(run_id),
                native_item_id: Some(call.id.clone()),
                request_id: request_id.map(str::to_owned),
                parent_tool_call_id: None,
                tool_name: call.name.clone(),
                tool_category: classify_tool_category(&call.name).to_owned(),
                status,
                attempt_count: 1,
                started_at_ms: None,
                ended_at_ms,
                provenance: self.provenance(Completeness::Partial, Some(gaps.join(","))),
            },
        }
    }

    /// 一次编排子调用的记录：它属于哪个父工具、哪次请求。
    ///
    /// 子调用没有自己的时间戳，started_at_ms 与 ended_at_ms 保持 None，
    /// 父工具的时间窗是它的上界而不是它自己的执行时长。
    fn child(
        &self,
        key: &RecordKey,
        child: &ChildCall,
        parent_tool_call_id: &str,
        request_id: Option<&str>,
    ) -> EventEnvelope {
        let run_id = self.run_id;
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: child.id.clone(),
            run_id: run_id.to_owned(),
            recorded_at_ms: None,
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: key.entity(run_id),
                native_item_id: child.id.clone(),
                request_id: request_id.map(str::to_owned),
                parent_tool_call_id: Some(parent_tool_call_id.to_owned()),
                tool_name: child.name.clone(),
                tool_category: classify_tool_category(&child.name).to_owned(),
                status: child.status,
                attempt_count: 1,
                started_at_ms: None,
                ended_at_ms: None,
                provenance: self
                    .provenance(Completeness::Partial, Some("missing_timestamp".to_owned())),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redaction::check_public_redaction;
    use crate::usage::{Bounds, Input, Semantics};

    const RUN: &str = "run_01kbg8m2q4r6t8v9x0z2b4d6f8";

    /// 一条助手消息：带用量与上游回复 ID，可选一次工具调用公告。
    fn assistant(
        at: i64,
        input: u64,
        output: u64,
        cache_read: u64,
        call: Option<(&str, &str)>,
    ) -> Value {
        assistant_with_ids(
            &format!("msg_{at}"),
            &format!("resp_{at}"),
            at,
            input,
            output,
            cache_read,
            call,
        )
    }

    /// 一条助手消息，消息 ID 与回复 ID 由调用方给出。
    #[allow(clippy::too_many_arguments)]
    fn assistant_with_ids(
        message_id: &str,
        response_id: &str,
        at: i64,
        input: u64,
        output: u64,
        cache_read: u64,
        call: Option<(&str, &str)>,
    ) -> Value {
        let mut content = vec![serde_json::json!({"type": "text", "text": "synthetic"})];
        if let Some((id, name)) = call {
            content.push(serde_json::json!({
                "type": "toolCall",
                "id": id,
                "name": name,
                "arguments": {"cwd": "C:\\Users\\dev\\fixture"},
            }));
        }
        serde_json::json!({
            "message_id": message_id,
            "turn_id": "turn_1",
            "message": {
                "role": "assistant",
                "api": "anthropic-messages",
                "provider": "minimax",
                "model": "MiniMax-M4",
                "responseId": response_id,
                "stopReason": "toolUse",
                "timestamp": at,
                "usage": {
                    "input": input,
                    "output": output,
                    "cacheRead": cache_read,
                    "cacheWrite": 0,
                    "totalTokens": input + output + cache_read,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
                },
                "content": content,
            }
        })
    }

    /// 一条工具结果消息。
    fn tool_result(at: i64, call_id: &str, name: &str, is_error: bool) -> Value {
        tool_result_with_message_id(&format!("msg_r_{at}"), at, call_id, name, is_error)
    }

    fn tool_result_with_message_id(
        message_id: &str,
        at: i64,
        call_id: &str,
        name: &str,
        is_error: bool,
    ) -> Value {
        serde_json::json!({
            "message_id": message_id,
            "turn_id": "turn_1",
            "message": {
                "role": "toolResult",
                "toolCallId": call_id,
                "toolName": name,
                "isError": is_error,
                "timestamp": at,
                "content": "synthetic output",
            }
        })
    }

    /// 一条带编排子调用的工具结果消息。
    fn tool_result_with_children(at: i64, call_id: &str) -> Value {
        serde_json::json!({
            "message_id": format!("msg_c_{at}"),
            "turn_id": "turn_1",
            "message": {
                "role": "toolResult",
                "toolCallId": call_id,
                "toolName": "run_code",
                "isError": false,
                "timestamp": at,
                "content": "synthetic output",
                "details": {
                    "ptc": {
                        "version": 1,
                        "child_calls": [
                            {
                                "child_tool_call_id": "child_1",
                                "parent_tool_call_id": call_id,
                                "tool_name": "bash",
                                "status": "completed",
                                "input": {"command": "echo synthetic"},
                            },
                            {
                                "child_tool_call_id": "child_2",
                                "parent_tool_call_id": call_id,
                                "tool_name": "read",
                                "status": "failed",
                                "is_error": true,
                                "input": {"path": "C:\\Users\\dev\\fixture.txt"},
                            },
                        ],
                    },
                },
            }
        })
    }

    /// 一条压缩摘要记录：真实会话日志里带 history_artifact，不产出任何记录。
    fn compaction_summary(at: i64) -> Value {
        serde_json::json!({
            "message_id": format!("msg_cs_{at}"),
            "turn_id": "turn_1",
            "message": {
                "role": "compactionSummary",
                "summary": "synthetic compaction summary",
                "tokensBefore": 120000,
                "tokensBeforeSource": "context",
                "timestamp": at,
            },
            "history_artifact": {
                "schemaVersion": 1,
                "generation": 3,
                "producedBy": "synthetic",
                "parentSnapshot": "synthetic-snapshot",
            },
        })
    }

    /// 一条助手消息，用量由调用方给出。
    fn assistant_with_usage(at: i64, usage: Value) -> Value {
        let mut value = assistant(at, 1, 1, 0, None);
        value["message"]["usage"] = usage;
        value
    }

    fn log(values: &[Value]) -> String {
        let mut text = values
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        text.push('\n');
        text
    }

    fn parse(content: &str) -> Vec<EventEnvelope> {
        parse_mcode_jsonl(RUN, "prod", content).unwrap()
    }

    fn parse_filtered(content: &str, filter: &McodeFilter) -> Result<Parsed, String> {
        parse_mcode_jsonl_with_filter(RUN, "prod", content, filter)
    }

    #[test]
    fn a_session_log_publishes_requests_tools_and_child_calls() {
        let content = log(&[
            assistant(1_000, 24_098, 207, 5_700, Some(("call_1", "run_code"))),
            tool_result_with_children(21_000, "call_1"),
            assistant(21_100, 2_973, 571, 30_004, Some(("call_2", "skill"))),
        ]);
        let events = parse(&content);
        // 2 个请求、1 个工具、2 个子调用；第二个请求的工具还没有结果，仍在等待。
        assert_eq!(events.len(), 5);
        for event in &events {
            assert!(
                check_public_redaction(event).is_ok(),
                "event failed redaction: {event:?}"
            );
        }

        // 身份只由上游稳定 ID 决定：既没有会话 anchor，也没有承载记录的消息 ID。
        assert_eq!(
            events[0].ingest_event_id,
            "minimax_code_session_jsonl:resp:resp_1000"
        );
        assert_eq!(
            events[1].ingest_event_id,
            "minimax_code_session_jsonl:call:call_1"
        );
        assert_eq!(
            events[2].ingest_event_id,
            "minimax_code_session_jsonl:child:child_1"
        );

        match &events[0].payload {
            EventPayload::RequestCompleted {
                request_id,
                raw_model_id,
                effort,
                status,
                started_at_ms,
                ended_at_ms,
                request_latency_ms,
                usage,
                observed_usage,
                raw_usage,
                cost_usd,
                provenance,
                ..
            } => {
                assert_eq!(raw_model_id, "MiniMax-M4");
                assert_eq!(effort.configured_effort, None);
                assert_eq!(*status, RunStatus::Succeeded);
                // timestamp 是请求创建的时刻；日志没有回复完成时刻。
                assert_eq!(*started_at_ms, Some(1_000));
                assert_eq!(*ended_at_ms, None);
                assert_eq!(*request_latency_ms, None);
                assert_eq!(usage.input_tokens, Some(29_798));
                assert_eq!(usage.uncached_input_tokens, Some(24_098));
                assert_eq!(usage.cache_read_input_tokens, Some(5_700));
                assert_eq!(usage.cache_write_input_tokens, Some(0));
                assert_eq!(usage.output_tokens, Some(207));
                assert_eq!(usage.reasoning_output_tokens, None);
                assert!(observed_usage.is_none());
                assert_eq!(*cost_usd, None);
                assert_eq!(provenance.source, SOURCE_NAME);
                assert_eq!(provenance.metric_mode, MetricMode::Delta);
                assert_eq!(provenance.scope, MetricScope::RunSelf);
                // 会话 anchor 不参与身份，也不发布。
                assert_eq!(provenance.source_anchor, None);
                assert!(
                    provenance
                        .gap_reason
                        .as_deref()
                        .is_some_and(|reason| reason.contains("missing_request_end")),
                    "{provenance:?}"
                );
                assert_eq!(request_id, &format!("{RUN}:{}", events[0].ingest_event_id));
                let raw = raw_usage.as_ref().expect("raw usage");
                assert!(raw.as_object().is_some_and(|map| {
                    map.values()
                        .all(|value| value.is_number() || value.is_null())
                }));
            }
            other => panic!("expected RequestCompleted, got {other:?}"),
        }

        match &events[1].payload {
            EventPayload::ToolCallCompleted {
                tool_name,
                tool_category,
                status,
                attempt_count,
                started_at_ms,
                ended_at_ms,
                request_id,
                parent_tool_call_id,
                provenance,
                ..
            } => {
                assert_eq!(tool_name, "run_code");
                assert_eq!(tool_category, "shell_exec");
                assert_eq!(*status, ToolStatus::Succeeded);
                assert_eq!(*attempt_count, 1);
                // 日志不记录调用发出的时刻：只有结果时刻，没有起点，也就没有耗时。
                assert_eq!(*started_at_ms, None);
                assert_eq!(*ended_at_ms, Some(21_000));
                assert!(request_id.is_some());
                assert_eq!(*parent_tool_call_id, None);
                assert!(
                    provenance
                        .gap_reason
                        .as_deref()
                        .is_some_and(|reason| reason.contains("tool_announcement_time_unknown")),
                    "{provenance:?}"
                );
            }
            other => panic!("expected ToolCallCompleted, got {other:?}"),
        }

        // 两个编排子调用挂在父工具下面，没有自己的时间戳。
        let parent = format!("{RUN}:{}", events[1].ingest_event_id);
        for (index, status) in [ToolStatus::Succeeded, ToolStatus::Failed]
            .iter()
            .enumerate()
        {
            match &events[2 + index].payload {
                EventPayload::ToolCallCompleted {
                    tool_name,
                    parent_tool_call_id,
                    started_at_ms,
                    ended_at_ms,
                    status: own,
                    ..
                } => {
                    assert_eq!(tool_name, if index == 0 { "bash" } else { "read" });
                    assert_eq!(*own, *status);
                    assert_eq!(parent_tool_call_id.as_deref(), Some(parent.as_str()));
                    assert_eq!(*started_at_ms, None);
                    assert_eq!(*ended_at_ms, None);
                }
                other => panic!("expected ToolCallCompleted, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_input_total_partitions_the_three_disjoint_categories() {
        assert_eq!(
            Semantics::of(SOURCE_NAME),
            Semantics {
                input: Input::Partition
            }
        );
        let usage = NormalizedUsage {
            input_tokens: Some(29_798),
            uncached_input_tokens: Some(24_098),
            cache_read_input_tokens: Some(5_700),
            cache_write_input_tokens: Some(0),
            output_tokens: Some(207),
            reasoning_output_tokens: None,
        };
        let (bounds, conflicts) = Bounds::disclosed(&usage).close(Semantics::of(SOURCE_NAME));
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert_eq!(bounds.exact[crate::usage::INPUT], Some(29_798));
        let broken = NormalizedUsage {
            input_tokens: Some(1),
            ..usage.clone()
        };
        let (bounds, conflicts) = Bounds::disclosed(&broken).close(Semantics::of(SOURCE_NAME));
        assert_eq!(conflicts, ["input_tokens"]);
        assert_eq!(bounds.exact[crate::usage::INPUT], None);
    }

    #[test]
    fn a_log_of_another_format_is_rejected_before_writes() {
        let foreign = "{\"type\":\"turn.completed\",\"model\":\"gpt\"}\n";
        let err = parse_mcode_jsonl(RUN, "prod", foreign).unwrap_err();
        assert!(err.contains("unsupported_mcode_log"), "{err}");
        let mixed = format!("{}{foreign}", log(&[assistant(1_000, 1, 1, 0, None)]));
        let err = parse_mcode_jsonl(RUN, "prod", &mixed).unwrap_err();
        assert!(err.contains("mixed_mcode_records"), "{err}");
    }

    #[test]
    fn a_tool_without_a_result_stays_pending_until_the_log_stops_growing() {
        let content = log(&[assistant(1_000, 10, 5, 0, Some(("call_1", "run_code")))]);
        let parsed = parse_filtered(&content, &McodeFilter::default()).unwrap();
        assert_eq!(parsed.pending.pending_tools, 1);
        assert_eq!(parsed.events.len(), 1);
        let finalized = parse_filtered(
            &content,
            &McodeFilter {
                finalize: true,
                ..McodeFilter::default()
            },
        )
        .unwrap();
        assert_eq!(finalized.pending.pending_tools, 0);
        assert_eq!(finalized.events.len(), 2);
        match &finalized.events[1].payload {
            EventPayload::ToolCallCompleted {
                status,
                started_at_ms,
                ended_at_ms,
                ..
            } => {
                assert_eq!(*status, ToolStatus::Unknown);
                assert_eq!(*started_at_ms, None);
                assert_eq!(*ended_at_ms, None);
            }
            other => panic!("expected ToolCallCompleted, got {other:?}"),
        }
    }

    #[test]
    fn a_range_selects_requests_by_their_creation_time() {
        // 请求在 1_000 ms 创建，回复在 61_000 ms 才完成（上游不记录这个时刻），
        // 工具结果在 62_000 ms 写出。
        let content = log(&[
            assistant(1_000, 10, 5, 0, Some(("call_1", "run_code"))),
            tool_result(62_000, "call_1", "run_code", false),
        ]);
        // 按回复时间划的窗口选不到任何请求：选区按创建时刻。
        let by_reply_time = parse_filtered(
            &content,
            &McodeFilter {
                since_ms: Some(60_000),
                until_ms: Some(63_000),
                ..McodeFilter::default()
            },
        )
        .unwrap();
        assert!(by_reply_time.events.is_empty());

        // 按创建时刻选中的请求，连同它公告的工具与越过上界的结果一起归属。
        let by_creation = parse_filtered(
            &content,
            &McodeFilter {
                since_ms: Some(1_000),
                until_ms: Some(1_000),
                ..McodeFilter::default()
            },
        )
        .unwrap();
        assert_eq!(by_creation.events.len(), 2);
        assert_eq!(
            by_creation.events[0].ingest_event_id,
            "minimax_code_session_jsonl:resp:resp_1000"
        );
        assert_eq!(
            by_creation.events[1].ingest_event_id,
            "minimax_code_session_jsonl:call:call_1"
        );
    }

    #[test]
    fn a_compaction_summary_is_a_session_record_without_a_record_of_its_own() {
        let content = log(&[
            assistant(1_000, 10, 5, 0, Some(("call_1", "run_code"))),
            compaction_summary(1_500),
            tool_result(21_000, "call_1", "run_code", false),
        ]);
        let parsed = parse_filtered(&content, &McodeFilter::default()).unwrap();
        assert_eq!(parsed.events.len(), 2);
        assert_eq!(parsed.pending.pending_tools, 0);
        assert_eq!(
            parsed.events[0].ingest_event_id,
            "minimax_code_session_jsonl:resp:resp_1000"
        );
        assert_eq!(
            parsed.events[1].ingest_event_id,
            "minimax_code_session_jsonl:call:call_1"
        );
        for event in &parsed.events {
            assert!(
                check_public_redaction(event).is_ok(),
                "event failed redaction: {event:?}"
            );
        }
    }

    #[test]
    fn an_unfinished_final_line_is_deferred_until_the_log_stops_growing() {
        let complete = log(&[assistant(1_000, 10, 5, 0, None)]);
        let unfinished = format!("{complete}{{\"message_id\":\"msg_half\"");
        let parsed = parse_filtered(&unfinished, &McodeFilter::default()).unwrap();
        assert!(parsed.pending.incomplete_tail);
        assert_eq!(parsed.events.len(), 1);
        let err = parse_filtered(
            &unfinished,
            &McodeFilter {
                finalize: true,
                ..McodeFilter::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("incomplete_tail"), "{err}");
        let parsed = parse_filtered(&complete, &McodeFilter::default()).unwrap();
        assert!(!parsed.pending.incomplete_tail);
    }

    #[test]
    fn a_malformed_line_still_fails() {
        let content = format!(
            "{{\"broken\":}}\n{}",
            log(&[assistant(1_000, 10, 5, 0, None)])
        );
        let err = parse_mcode_jsonl(RUN, "prod", &content).unwrap_err();
        assert!(err.contains("格式无效"), "{err}");
    }

    #[test]
    fn a_ranged_import_without_a_timestamp_fails() {
        let mut message = assistant(1_000, 10, 5, 0, None);
        message["message"]["timestamp"] = Value::Null;
        let content = log(&[message]);
        let err = parse_filtered(
            &content,
            &McodeFilter {
                since_ms: Some(0),
                ..McodeFilter::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("missing_range_timestamp"), "{err}");
    }

    #[test]
    fn a_usage_that_contradicts_the_upstream_total_fails() {
        let content = log(&[assistant_with_usage(
            1_000,
            serde_json::json!({
                "input": 10,
                "output": 5,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 999,
            }),
        )]);
        let err = parse_mcode_jsonl(RUN, "prod", &content).unwrap_err();
        assert!(err.contains("mcode_usage_semantics_mismatch"), "{err}");
        let content = log(&[assistant_with_usage(
            1_000,
            serde_json::json!({
                "input": 10,
                "output": 5,
                "cacheRead": 0,
                "cacheWrite": 3,
                "totalTokens": 999,
            }),
        )]);
        let events = parse(&content);
        match &events[0].payload {
            EventPayload::RequestCompleted { provenance, .. } => {
                assert!(
                    provenance
                        .gap_reason
                        .as_deref()
                        .is_some_and(|reason| reason.contains("upstream_total_unverifiable")),
                    "{provenance:?}"
                );
            }
            other => panic!("expected RequestCompleted, got {other:?}"),
        }
    }

    #[test]
    fn two_results_for_one_call_fail() {
        let content = log(&[
            assistant(1_000, 10, 5, 0, Some(("call_1", "run_code"))),
            tool_result(21_000, "call_1", "run_code", false),
            tool_result(22_000, "call_1", "run_code", true),
        ]);
        let err = parse_mcode_jsonl(RUN, "prod", &content).unwrap_err();
        assert!(err.contains("duplicate_tool_result"), "{err}");
    }

    #[test]
    fn a_reply_without_a_stop_reason_is_not_a_success() {
        let mut message = assistant(1_000, 10, 5, 0, None);
        message["message"]["stopReason"] = Value::Null;
        let content = log(&[message]);
        let events = parse(&content);
        match &events[0].payload {
            EventPayload::RequestCompleted {
                status, provenance, ..
            } => {
                assert_ne!(*status, RunStatus::Succeeded);
                assert!(
                    provenance
                        .gap_reason
                        .as_deref()
                        .is_some_and(|reason| reason.contains("unknown_stop_reason")),
                    "{provenance:?}"
                );
            }
            other => panic!("expected RequestCompleted, got {other:?}"),
        }
    }

    /// 评审复现：中断的回复不发布任何精确计量，只保留观测下界。
    #[test]
    fn an_interrupted_reply_publishes_no_exact_usage() {
        let mut message = assistant(1_000, 10, 0, 0, None);
        message["message"]["stopReason"] = serde_json::json!("aborted");
        let content = log(&[message]);
        let events = parse(&content);
        match &events[0].payload {
            EventPayload::RequestCompleted {
                status,
                usage,
                observed_usage,
                provenance,
                ..
            } => {
                assert_eq!(*status, RunStatus::Aborted);
                // 用量可能晚于 responseId 到达：精确值一律未知，绝不发布成「没有消耗」。
                assert_eq!(*usage, NormalizedUsage::default());
                let observed = observed_usage.as_ref().expect("observed lower bound");
                assert_eq!(observed.uncached_input_tokens, Some(10));
                assert_eq!(observed.output_tokens, Some(0));
                let reason = provenance.gap_reason.as_deref().unwrap_or_default();
                assert!(reason.contains("interrupted_usage_unknown"), "{reason}");
                // 停止原因已知：不再声明 unknown_stop_reason。
                assert!(!reason.contains("unknown_stop_reason"), "{reason}");
            }
            other => panic!("expected RequestCompleted, got {other:?}"),
        }
    }

    /// 评审复现：上游 error 终态记为 failed，用量同样只保留观测下界。
    #[test]
    fn a_failed_reply_keeps_its_status_and_publishes_no_exact_usage() {
        let mut message = assistant(1_000, 0, 0, 0, None);
        message["message"]["stopReason"] = serde_json::json!("error");
        let content = log(&[message]);
        let events = parse(&content);
        match &events[0].payload {
            EventPayload::RequestCompleted {
                status,
                usage,
                observed_usage,
                provenance,
                ..
            } => {
                assert_eq!(*status, RunStatus::Failed);
                assert_eq!(*usage, NormalizedUsage::default());
                let observed = observed_usage.as_ref().expect("observed lower bound");
                assert_eq!(observed.uncached_input_tokens, Some(0));
                let reason = provenance.gap_reason.as_deref().unwrap_or_default();
                assert!(reason.contains("interrupted_usage_unknown"), "{reason}");
                assert!(!reason.contains("unknown_stop_reason"), "{reason}");
            }
            other => panic!("expected RequestCompleted, got {other:?}"),
        }
    }

    #[test]
    fn the_top_level_tool_declares_the_unknown_announcement_time() {
        let content = log(&[
            assistant(1_000, 10, 5, 0, Some(("call_1", "run_code"))),
            tool_result(21_000, "call_1", "run_code", false),
        ]);
        let events = parse(&content);
        match &events[1].payload {
            EventPayload::ToolCallCompleted { provenance, .. } => {
                assert!(
                    provenance
                        .gap_reason
                        .as_deref()
                        .is_some_and(|reason| reason.contains("tool_announcement_time_unknown")),
                    "{provenance:?}"
                );
                assert_eq!(provenance.completeness, Completeness::Partial);
            }
            other => panic!("expected ToolCallCompleted, got {other:?}"),
        }
    }

    /// 评审复现：没有公告的工具结果与公告过的工具用同一个键，不会被再计一次。
    #[test]
    fn a_tool_result_without_an_announcement_shares_the_announced_key() {
        let announced = parse(&log(&[
            assistant(1_000, 10, 5, 0, Some(("call_1", "run_code"))),
            tool_result(21_000, "call_1", "run_code", false),
        ]));
        let truncated = parse(&log(&[tool_result(21_000, "call_1", "run_code", false)]));
        assert_eq!(truncated.len(), 1);
        assert_eq!(
            truncated[0].ingest_event_id, announced[1].ingest_event_id,
            "同一次调用在截断副本里必须是同一个键"
        );
        match &truncated[0].payload {
            EventPayload::ToolCallCompleted {
                request_id,
                started_at_ms,
                ended_at_ms,
                native_item_id,
                ..
            } => {
                assert_eq!(*request_id, None);
                assert_eq!(*started_at_ms, None);
                assert_eq!(*ended_at_ms, Some(21_000));
                assert_eq!(native_item_id.as_deref(), Some("call_1"));
            }
            other => panic!("expected ToolCallCompleted, got {other:?}"),
        }
    }

    #[test]
    fn a_reply_without_a_response_id_fails() {
        let mut message = assistant(1_000, 10, 5, 0, None);
        message["message"]
            .as_object_mut()
            .expect("message")
            .remove("responseId");
        let content = log(&[message]);
        let err = parse_mcode_jsonl(RUN, "prod", &content).unwrap_err();
        assert!(err.contains("missing_response_id"), "{err}");
    }

    #[test]
    fn two_replies_with_one_response_id_fail() {
        let first = assistant_with_ids("msg_a", "resp_same", 1_000, 10, 5, 0, None);
        let second = assistant_with_ids("msg_b", "resp_same", 2_000, 10, 5, 0, None);
        let content = log(&[first, second]);
        let err = parse_mcode_jsonl(RUN, "prod", &content).unwrap_err();
        assert!(err.contains("duplicate_response_id"), "{err}");
    }

    #[test]
    fn the_same_record_written_twice_is_ignored() {
        let message = assistant(1_000, 10, 5, 0, Some(("call_1", "run_code")));
        let content = log(&[message.clone(), message]);
        let events = parse(&content);
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].ingest_event_id,
            "minimax_code_session_jsonl:resp:resp_1000"
        );
    }

    #[test]
    fn two_different_records_with_one_message_id_fail() {
        let mut other = assistant(1_000, 10, 5, 0, None);
        other["message"]["timestamp"] = serde_json::json!(1_001);
        let content = log(&[assistant(1_000, 10, 5, 0, None), other]);
        let err = parse_mcode_jsonl(RUN, "prod", &content).unwrap_err();
        assert!(err.contains("duplicate_message_id"), "{err}");
    }

    #[test]
    fn a_request_publishes_the_upstream_response_id_and_a_tool_its_call_id() {
        let content = log(&[
            assistant(1_000, 10, 5, 0, Some(("call_1", "run_code"))),
            tool_result(21_000, "call_1", "run_code", false),
        ]);
        let events = parse(&content);
        match &events[0].payload {
            EventPayload::RequestCompleted {
                native_message_id, ..
            } => {
                // 承载记录的消息 ID 不参与身份，也不发布。
                assert_eq!(*native_message_id, None);
            }
            other => panic!("expected RequestCompleted, got {other:?}"),
        }
        assert_eq!(events[0].native_event_id.as_deref(), Some("resp_1000"));
        match &events[1].payload {
            EventPayload::ToolCallCompleted { native_item_id, .. } => {
                assert_eq!(native_item_id.as_deref(), Some("call_1"));
            }
            other => panic!("expected ToolCallCompleted, got {other:?}"),
        }
        assert_eq!(events[1].native_event_id.as_deref(), Some("call_1"));
    }

    /// 评审复现：压缩重建重新生成 message_id，但 responseId、用量与工具调用不变；
    /// 重建前后发布的记录必须逐条相同，重导时才会被判为同一条而不是再计一次。
    #[test]
    fn a_compaction_rewrite_keeps_every_record_identical() {
        let before = parse(&log(&[
            assistant_with_ids(
                "msg_before",
                "resp_1",
                1_000,
                10,
                5,
                0,
                Some(("call_1", "run_code")),
            ),
            tool_result_with_message_id("msg_r_before", 21_000, "call_1", "run_code", false),
        ]));
        let after = parse(&log(&[
            assistant_with_ids(
                "msg_after",
                "resp_1",
                1_000,
                10,
                5,
                0,
                Some(("call_1", "run_code")),
            ),
            tool_result_with_message_id("msg_r_after", 21_000, "call_1", "run_code", false),
        ]));
        assert_eq!(before.len(), after.len());
        for (old, new) in before.iter().zip(&after) {
            assert_eq!(old.ingest_event_id, new.ingest_event_id);
            assert!(
                old.same_record(new),
                "压缩重建后的同一条记录必须与原记录相同：{old:?} / {new:?}"
            );
        }
    }

    #[test]
    fn an_empty_log_publishes_nothing() {
        let parsed = parse_filtered("", &McodeFilter::default()).unwrap();
        assert!(parsed.events.is_empty());
        assert_eq!(parsed.pending.pending_tools, 0);
    }
}
