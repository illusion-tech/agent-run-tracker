//! 核心去重与聚合不变量实现：
//! 1. 按独立计数流键 `CounterStreamKey` 做单调高水位累计快照基线求差：
//!    - 已知初始基线（如 120 → 150 → 165）：净增量 = 45；
//!    - 缺失初始基线（如未知起点，先见 150 再见 165）：首帧建基线不计全量，仅确认观测增量 15，完整总量保持未知；
//!    - 同一计数流内的重复或乱序快照（`cur <= prev`）：高水位不回退、净增量为 0，绝不因乱序误判重置而双计；
//! 2. 并发工具区间的累计耗时与时间轴并集计算。

use std::collections::BTreeMap;

use crate::schema::{CounterStreamKey, NormalizedUsage};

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
