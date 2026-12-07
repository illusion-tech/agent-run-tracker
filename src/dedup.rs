//! 并发工具区间的累计耗时与时间轴并集计算。
//!
//! 累计计数器的归因见 `counter.rs`。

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
