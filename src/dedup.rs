//! 核心去重与聚合不变量实现：
//! 1. 按独立计数流键 `CounterStreamKey` 做单调高水位累计快照基线求差：
//!    - 已知初始基线（如 120 → 150 → 165）：净增量 = 45；
//!    - 缺失初始基线（如未知起点，先见 150 再见 165）：首帧建基线不计全量，仅确认观测增量 15，完整总量保持未知；
//!    - 同一计数流内的重复或乱序快照（`cur <= prev`）：高水位不回退、净增量为 0，绝不因乱序误判重置而双计；
//! 2. 并发工具区间的累计耗时与时间轴并集计算；
//! 3. 同一 Run 内按原生事件 ID 识别重复事件，不依赖采集源文件路径或 `producer_instance_id`。

use std::collections::BTreeMap;

use crate::adapters::claude_code::STREAM_JSON_SOURCE_NAME;
use crate::schema::{
    Completeness, CounterStreamKey, EventEnvelope, EventPayload, MetricMode, NormalizedUsage,
};

/// 返回事件在同一 Run 内的原生身份。
///
/// 只有来源提供原生事件 ID（`native_event_id`）的请求与工具事件才有原生身份。
/// `stream-json` 的 `result` 汇总会按模型拆成多条请求，只有这类请求的身份包含
/// `model_id`；其他请求的模型不同属于内容冲突。只有 `native_message_id` 的请求
/// 不在此识别：同一消息可对应多条并行工具记录，由派生库按消息 ID 去重。
pub fn native_identity(event: &EventEnvelope) -> Option<String> {
    let native = event.native_event_id.as_deref()?;
    let parts = match &event.payload {
        EventPayload::RequestCompleted {
            model_id,
            native_message_id,
            provenance,
            ..
        } => {
            let per_model_summary =
                provenance.source == STREAM_JSON_SOURCE_NAME && native_message_id.is_none();
            [
                provenance.source.as_str(),
                "request",
                native,
                if per_model_summary {
                    model_id.as_str()
                } else {
                    ""
                },
            ]
        }
        EventPayload::ToolCallCompleted { provenance, .. } => {
            [provenance.source.as_str(), "tool", native, ""]
        }
        _ => return None,
    };
    serde_json::to_string(&parts).ok()
}

/// `stream-json` `result` 汇总所属的结果（来源与结果 UUID）。
///
/// 同一结果可以只带总用量（模型为 `unknown`），也可以按模型拆成多条明细，因此
/// 总量与明细需要按结果整体核对，不能逐条按模型比较。
pub fn result_summary_group(event: &EventEnvelope) -> Option<String> {
    let native = event.native_event_id.as_deref()?;
    match &event.payload {
        EventPayload::RequestCompleted {
            native_message_id: None,
            provenance,
            ..
        } if provenance.source == STREAM_JSON_SOURCE_NAME => {
            serde_json::to_string(&[provenance.source.as_str(), native]).ok()
        }
        _ => None,
    }
}

/// 一组请求事件的用量合计，用于核对同一结果的总量与分模型明细。
pub fn usage_totals<'a>(events: impl IntoIterator<Item = &'a EventEnvelope>) -> [u64; 5] {
    let mut totals = [0u64; 5];
    for event in events {
        if let EventPayload::RequestCompleted { usage, .. } = &event.payload {
            for (total, value) in totals.iter_mut().zip([
                usage.input_tokens,
                usage.cache_read_input_tokens,
                usage.cache_write_input_tokens,
                usage.output_tokens,
                usage.reasoning_output_tokens,
            ]) {
                *total += value.unwrap_or(0);
            }
        }
    }
    totals
}

/// 只有 `native_message_id`、没有原生事件 ID 的请求按消息归属的身份（来源与消息 ID）。
pub fn message_identity(event: &EventEnvelope) -> Option<String> {
    if event.native_event_id.is_some() {
        return None;
    }
    match &event.payload {
        EventPayload::RequestCompleted {
            native_message_id: Some(message),
            provenance,
            ..
        } => serde_json::to_string(&[provenance.source.as_str(), message.as_str()]).ok(),
        _ => None,
    }
}

/// 已证实与 Run 中某个 producer 来自同一日志时，改用该 producer 记录事件来源。
///
/// `ingest_event_id` 与实体 ID 保持不变；provenance 与计数流键中的 producer 改为
/// 已有 producer，使后续只与本批次重叠的片段也能找到同一日志的计数流。
pub fn adopt_producer(event: &mut EventEnvelope, producer: &str) {
    match &mut event.payload {
        EventPayload::RequestCompleted {
            counter_stream,
            provenance,
            ..
        } => {
            if let Some(key) = counter_stream
                && key.producer_instance_id == provenance.producer_instance_id
            {
                key.producer_instance_id = producer.to_string();
            }
            provenance.producer_instance_id = producer.to_string();
        }
        EventPayload::ToolCallCompleted { provenance, .. } => {
            provenance.producer_instance_id = producer.to_string();
        }
        _ => {}
    }
}

/// 计数流键去掉 producer 后的形状：形状相同的计数流可能是同一计数器。
pub fn stream_shape(key: &CounterStreamKey) -> CounterStreamKey {
    CounterStreamKey {
        producer_instance_id: String::new(),
        ..key.clone()
    }
}

/// 判断两条原生身份相同的事件是否记录同一事实。
///
/// 比较前清除采集期派生的标识：`ingest_event_id`、请求与工具实体 ID，以及
/// provenance 和计数流键中的 `producer_instance_id`。复制或截取同一份日志后，
/// 这些标识会随 producer 或流内序号变化，但事件内容不变。
pub fn same_native_event(a: &EventEnvelope, b: &EventEnvelope) -> bool {
    without_ingest_identity(a) == without_ingest_identity(b)
}

/// 判断待写入事件是否与 Run 中已有的同一事件（`ingest_event_id` 或原生身份相同）一致。
///
/// 除完全相同外，还接受两种只来自采集期处理的差异：
/// - 带原生身份的事件只有派生标识不同（如截头重放后请求序号变化）；
/// - 写入时为承接累计基线调整过计数流键，或标记过 `missing_initial_baseline`。
pub fn matches_existing(existing: &EventEnvelope, incoming: &EventEnvelope) -> bool {
    if existing == incoming {
        return true;
    }
    let adjusted = adjust_baseline_like(existing, incoming);
    if &adjusted == existing {
        return true;
    }
    native_identity(existing).is_some()
        && native_identity(&adjusted) == native_identity(existing)
        && same_native_event(existing, &adjusted)
}

/// 两条原生身份相同的事件是否记录同一事实（任一方向满足 [`matches_existing`] 即可）。
pub fn equivalent_events(a: &EventEnvelope, b: &EventEnvelope) -> bool {
    matches_existing(a, b) || matches_existing(b, a)
}

fn adjust_baseline_like(existing: &EventEnvelope, incoming: &EventEnvelope) -> EventEnvelope {
    let mut adjusted = incoming.clone();
    if let (Some(old), Some(new)) = (counter_stream_key(existing), counter_stream_key(incoming))
        && same_stream_except_producer(old, new)
    {
        let old = old.clone();
        set_counter_stream_key(&mut adjusted, old);
    }
    if has_missing_baseline_mark(existing) && !has_missing_baseline_mark(&adjusted) {
        mark_missing_initial_baseline(&mut adjusted);
    }
    adjusted
}

fn same_stream_except_producer(a: &CounterStreamKey, b: &CounterStreamKey) -> bool {
    let mut a = a.clone();
    let mut b = b.clone();
    a.producer_instance_id.clear();
    b.producer_instance_id.clear();
    a == b
}

/// 返回累计快照事件的计数流键。
pub fn counter_stream_key(event: &EventEnvelope) -> Option<&CounterStreamKey> {
    match &event.payload {
        EventPayload::RequestCompleted {
            counter_stream: Some(key),
            provenance,
            ..
        } if provenance.metric_mode == MetricMode::CumulativeSnapshot => Some(key.as_ref()),
        _ => None,
    }
}

/// 将累计快照事件改挂到另一条已核实的计数流上，使其承接该流的基线。
pub fn set_counter_stream_key(event: &mut EventEnvelope, key: CounterStreamKey) {
    if let EventPayload::RequestCompleted {
        counter_stream: Some(current),
        ..
    } = &mut event.payload
    {
        **current = key;
    }
}

/// 累计快照的计数流基线无法核实时，标记 `missing_initial_baseline`，使本帧只建立基线。
pub fn mark_missing_initial_baseline(event: &mut EventEnvelope) {
    if has_missing_baseline_mark(event) {
        return;
    }
    if let EventPayload::RequestCompleted { provenance, .. } = &mut event.payload {
        provenance.completeness = Completeness::Partial;
        provenance.gap_reason = Some(match provenance.gap_reason.take() {
            Some(reason) if !reason.is_empty() => format!("{reason},missing_initial_baseline"),
            _ => "missing_initial_baseline".to_string(),
        });
    }
}

pub fn has_missing_baseline_mark(event: &EventEnvelope) -> bool {
    matches!(
        &event.payload,
        EventPayload::RequestCompleted { provenance, .. }
            if provenance
                .gap_reason
                .as_deref()
                .is_some_and(|reason| reason.split(',').any(|r| r == "missing_initial_baseline"))
    )
}

fn without_ingest_identity(event: &EventEnvelope) -> EventEnvelope {
    let mut event = event.clone();
    event.ingest_event_id.clear();
    match &mut event.payload {
        EventPayload::RequestCompleted {
            request_id,
            counter_stream,
            provenance,
            ..
        } => {
            request_id.clear();
            if let Some(key) = counter_stream {
                key.producer_instance_id.clear();
            }
            provenance.producer_instance_id.clear();
        }
        EventPayload::ToolCallCompleted {
            tool_call_id,
            request_id,
            parent_tool_call_id,
            provenance,
            ..
        } => {
            tool_call_id.clear();
            *request_id = None;
            *parent_tool_call_id = None;
            provenance.producer_instance_id.clear();
        }
        _ => {}
    }
    event
}

/// 按独立 `CounterStreamKey` 维护累计快照单调高水位基线并产出非负净增量。
#[derive(Default)]
pub struct CounterStreamDiffer {
    baselines: BTreeMap<CounterStreamKey, NormalizedUsage>,
}

/// 差分结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffOutcome {
    pub delta: NormalizedUsage,
    /// 同计数流中收到不高于当前高水位的重复或乱序快照（净增量按 0 处理，高水位不回退）。
    pub stale_or_duplicate: bool,
    /// 首次遇到该流且缺失初始基线：本帧仅用于建立观测基线，完整总量未知。
    pub missing_initial_baseline: bool,
}

impl CounterStreamDiffer {
    /// 预先登记会话启动或恢复时刻的已知基线快照（不产出净增量）。
    pub fn seed_baseline(&mut self, key: CounterStreamKey, snapshot: NormalizedUsage) {
        self.baselines.insert(key, snapshot);
    }

    /// 返回指定计数流当前已记录的高水位基线（若存在）。
    pub fn current_baseline(&self, key: &CounterStreamKey) -> Option<&NormalizedUsage> {
        self.baselines.get(key)
    }

    /// 输入同一计数流的最新累计快照（默认假设全新进程起点基线为 0，若未 seed 则以首帧作为从 0 起的增量）。
    pub fn observe_snapshot(
        &mut self,
        key: CounterStreamKey,
        snapshot: &NormalizedUsage,
    ) -> DiffOutcome {
        self.observe_snapshot_with_baseline_known(key, snapshot, true)
    }

    /// 输入同一计数流的最新累计快照，并显式声明是否已知初始基线。
    ///
    /// - `initial_baseline_known == true`：若尚未记录基线，视为从 0 起算（全新会话首帧）。
    /// - `initial_baseline_known == false`：若尚未记录基线（中途接入/恢复会话且缺少恢复前基线），
    ///   以首帧建立高水位基线，本帧不计入净增量（返回全 `None` 并标记 `missing_initial_baseline = true`）；
    ///   后续帧仅产出相对首帧的已观测增量。
    pub fn observe_snapshot_with_baseline_known(
        &mut self,
        key: CounterStreamKey,
        snapshot: &NormalizedUsage,
        initial_baseline_known: bool,
    ) -> DiffOutcome {
        let Some(prev) = self.baselines.get(&key).cloned() else {
            self.baselines.insert(key, snapshot.clone());
            if initial_baseline_known {
                return DiffOutcome {
                    delta: snapshot.clone(),
                    stale_or_duplicate: false,
                    missing_initial_baseline: false,
                };
            } else {
                return DiffOutcome {
                    delta: NormalizedUsage::default(),
                    stale_or_duplicate: false,
                    missing_initial_baseline: true,
                };
            }
        };

        let mut stale_or_duplicate = false;
        let mut next_hwm = prev.clone();

        let mut diff_field =
            |cur: Option<u64>, prev_val: Option<u64>| -> (Option<u64>, Option<u64>) {
                match (cur, prev_val) {
                    (Some(c), Some(o)) if c > o => (Some(c - o), Some(c)),
                    (Some(c), Some(o)) => {
                        // cur <= prev：重复或乱序旧快照，高水位保持 o，净增量为 0
                        stale_or_duplicate = true;
                        let _ = c;
                        (Some(0), Some(o))
                    }
                    (Some(c), None) => {
                        if initial_baseline_known {
                            (Some(c), Some(c))
                        } else {
                            (None, Some(c))
                        }
                    }
                    (None, o) => (None, o),
                }
            };

        let (d_in, h_in) = diff_field(snapshot.input_tokens, prev.input_tokens);
        let (d_cr, h_cr) = diff_field(
            snapshot.cache_read_input_tokens,
            prev.cache_read_input_tokens,
        );
        let (d_cw, h_cw) = diff_field(
            snapshot.cache_write_input_tokens,
            prev.cache_write_input_tokens,
        );
        let (d_out, h_out) = diff_field(snapshot.output_tokens, prev.output_tokens);
        let (d_reas, h_reas) = diff_field(
            snapshot.reasoning_output_tokens,
            prev.reasoning_output_tokens,
        );

        next_hwm.input_tokens = h_in;
        next_hwm.cache_read_input_tokens = h_cr;
        next_hwm.cache_write_input_tokens = h_cw;
        next_hwm.output_tokens = h_out;
        next_hwm.reasoning_output_tokens = h_reas;

        self.baselines.insert(key, next_hwm);
        DiffOutcome {
            delta: NormalizedUsage {
                input_tokens: d_in,
                cache_read_input_tokens: d_cr,
                cache_write_input_tokens: d_cw,
                output_tokens: d_out,
                reasoning_output_tokens: d_reas,
            },
            stale_or_duplicate,
            missing_initial_baseline: false,
        }
    }
}

/// 计算一组工具执行闭开区间 `[start_ms, end_ms)` 的 `(tool_cumulative_time_ms, tool_active_time_ms)`。
///
/// 无效或零长区间（`end <= start`）按 0 计。
pub fn tool_time_stats(intervals: &[(i64, i64)]) -> (u64, u64) {
    let mut valid: Vec<(i64, i64)> = intervals
        .iter()
        .copied()
        .filter(|&(start, end)| end > start)
        .collect();
    if valid.is_empty() {
        return (0, 0);
    }

    let cumulative: u64 = valid
        .iter()
        .map(|&(start, end)| u64::try_from(end - start).unwrap_or(0))
        .sum();

    valid.sort_unstable_by_key(|&(start, end)| (start, end));
    let mut active: u64 = 0;
    let (mut cur_start, mut cur_end) = valid[0];
    for &(start, end) in &valid[1..] {
        if start <= cur_end {
            cur_end = cur_end.max(end);
        } else {
            active += u64::try_from(cur_end - cur_start).unwrap_or(0);
            cur_start = start;
            cur_end = end;
        }
    }
    active += u64::try_from(cur_end - cur_start).unwrap_or(0);

    (cumulative, active)
}
