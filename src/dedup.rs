//! 核心去重与聚合不变量实现：
//! 1. 按独立计数流键 `CounterStreamKey` 做累计快照基线求差；
//! 2. 并发工具区间的累计耗时与时间轴并集计算。

use std::collections::BTreeMap;

use crate::schema::{CounterStreamKey, NormalizedUsage};

/// 按独立 `CounterStreamKey` 维护累计快照前序基线并产出非负净增量。
#[derive(Default)]
pub struct CounterStreamDiffer {
    baselines: BTreeMap<CounterStreamKey, NormalizedUsage>,
}

/// 差分结果：是否发生计数器重置（重置时以当前快照重建基线）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffOutcome {
    pub delta: NormalizedUsage,
    pub reset_detected: bool,
}

impl CounterStreamDiffer {
    /// 预先登记会话恢复时刻的基线快照（不产出净增量）。
    pub fn seed_baseline(&mut self, key: CounterStreamKey, snapshot: NormalizedUsage) {
        self.baselines.insert(key, snapshot);
    }

    /// 输入同一计数流的最新累计快照，返回相对前序基线的净增量并推进基线。
    pub fn observe_snapshot(
        &mut self,
        key: CounterStreamKey,
        snapshot: &NormalizedUsage,
    ) -> DiffOutcome {
        let Some(prev) = self.baselines.get(&key) else {
            self.baselines.insert(key, snapshot.clone());
            return DiffOutcome {
                delta: snapshot.clone(),
                reset_detected: false,
            };
        };

        let mut reset_detected = false;
        let diff_opt = |cur: Option<u64>, old: Option<u64>, reset: &mut bool| -> Option<u64> {
            match (cur, old) {
                (Some(c), Some(o)) if c >= o => Some(c - o),
                (Some(c), Some(_o)) => {
                    *reset = true;
                    Some(c)
                }
                (Some(c), None) => Some(c),
                (None, _) => None,
            }
        };

        let delta = NormalizedUsage {
            input_tokens: diff_opt(
                snapshot.input_tokens,
                prev.input_tokens,
                &mut reset_detected,
            ),
            cache_read_input_tokens: diff_opt(
                snapshot.cache_read_input_tokens,
                prev.cache_read_input_tokens,
                &mut reset_detected,
            ),
            cache_write_input_tokens: diff_opt(
                snapshot.cache_write_input_tokens,
                prev.cache_write_input_tokens,
                &mut reset_detected,
            ),
            output_tokens: diff_opt(
                snapshot.output_tokens,
                prev.output_tokens,
                &mut reset_detected,
            ),
            reasoning_output_tokens: diff_opt(
                snapshot.reasoning_output_tokens,
                prev.reasoning_output_tokens,
                &mut reset_detected,
            ),
        };

        self.baselines.insert(key, snapshot.clone());
        DiffOutcome {
            delta,
            reset_detected,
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
