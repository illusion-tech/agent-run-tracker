//! Run intervals are half-open. Reported wall time is independent evidence:
//! a disagreement must survive even if the clocks have been verified.

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct WallConflict {
    pub run_id: String,
    pub reported_ms: u64,
    pub interval_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct Timing {
    pub reported_wall_ms: Option<u64>,
    pub wall_records: usize,
    pub clock: &'static str,
    pub unavailable_reason: Option<&'static str>,
    pub union_ms: Option<u64>,
    pub span_ms: Option<u64>,
    pub parallel_ms: Option<u64>,
    pub overlap_extra_ms: Option<u64>,
    pub gap_ms: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<WallConflict>,
}

#[derive(Default)]
pub(super) struct Wall {
    pub records: usize,
    sum: u128,
}

impl Wall {
    pub fn record(&mut self, wall: Option<u64>) {
        if let Some(ms) = wall {
            self.records += 1;
            self.sum += u128::from(ms);
        }
    }

    pub fn total(&self) -> Option<u64> {
        (self.records > 0).then_some(u64::try_from(self.sum).ok()?)
    }
}

#[derive(Default)]
pub(in crate::store) struct Timeline {
    runs: usize,
    wall: Wall,
    endpoints: Vec<(i64, bool)>,
    conflicts: Vec<WallConflict>,
    reversed: bool,
}

impl Timeline {
    pub fn record(&mut self, id: &str, start: Option<i64>, end: Option<i64>, wall: Option<u64>) {
        self.runs += 1;
        self.wall.record(wall);
        let (Some(start), Some(end), Some(reported_ms)) = (start, end, wall) else {
            return;
        };
        if end < start {
            self.reversed = true;
            return;
        }
        let interval_ms = end.abs_diff(start);
        if reported_ms != interval_ms {
            self.conflicts.push(WallConflict {
                run_id: id.to_owned(),
                reported_ms,
                interval_ms,
            });
        }
        self.endpoints.extend([(start, true), (end, false)]);
    }

    pub fn finish(mut self, same_clock: bool) -> Timing {
        let clock = match self.runs {
            0 => "not_applicable",
            1 => "single_run",
            _ if same_clock => "caller_confirmed",
            _ => "unverified",
        };
        let unavailable_reason = if self.runs == 0 {
            Some("no_runs")
        } else if self.wall.records > 0 && self.wall.total().is_none() {
            Some("overflow")
        } else if self.reversed {
            Some("invalid_interval")
        } else if !self.conflicts.is_empty() {
            Some("wall_mismatch")
        } else if self.endpoints.len() / 2 != self.runs {
            Some("missing_interval")
        } else if self.runs > 1 && !same_clock {
            Some("clock_unverified")
        } else {
            None
        };
        let mut out = Timing {
            reported_wall_ms: self.wall.total(),
            wall_records: self.wall.records,
            clock,
            unavailable_reason,
            union_ms: None,
            span_ms: None,
            parallel_ms: None,
            overlap_extra_ms: None,
            gap_ms: None,
            conflicts: self.conflicts,
        };
        if unavailable_reason.is_some() {
            return out;
        }

        // Starts first at ties, including zero-length Runs. No duration is
        // charged between events at the same timestamp. The disjoint slices
        // sum to at most the span, which fits u64 even across the i64 limits.
        self.endpoints
            .sort_unstable_by_key(|&(at, start)| (at, !start));
        let first = self.endpoints[0].0;
        let mut prev = first;
        let (mut active, mut union, mut parallel) = (0usize, 0, 0);
        for (at, start) in self.endpoints {
            let elapsed = at.abs_diff(prev);
            if active > 0 {
                union += elapsed;
            }
            if active > 1 {
                parallel += elapsed;
            }
            if start {
                active += 1;
            } else {
                active -= 1;
            }
            prev = at;
        }
        let span = prev.abs_diff(first);
        out.union_ms = Some(union);
        out.span_ms = Some(span);
        out.parallel_ms = Some(parallel);
        out.overlap_extra_ms = out.reported_wall_ms.map(|wall| wall - union);
        out.gap_ms = Some(span - union);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extremes_and_overflow_do_not_wrap() {
        let mut t = Timeline::default();
        t.record("one", Some(i64::MIN), Some(i64::MAX), Some(u64::MAX));
        assert_eq!(t.finish(false).union_ms, Some(u64::MAX));
        let mut t = Timeline::default();
        t.record("one", Some(i64::MIN), Some(i64::MAX), Some(u64::MAX));
        t.record("two", Some(0), Some(1), Some(1));
        let out = t.finish(true);
        assert_eq!(out.reported_wall_ms, None);
        assert_eq!(out.wall_records, 2);
        assert_eq!(out.unavailable_reason, Some("overflow"));
        assert_eq!(out.union_ms, None);
    }

    #[test]
    fn zero_length_and_touching_intervals_do_not_overlap() {
        let mut t = Timeline::default();
        t.record("a", Some(-2), Some(0), Some(2));
        t.record("b", Some(0), Some(0), Some(0));
        t.record("c", Some(0), Some(2), Some(2));
        let out = t.finish(true);
        assert_eq!(out.union_ms, Some(4));
        assert_eq!(out.parallel_ms, Some(0));
        assert_eq!(out.overlap_extra_ms, Some(0));
    }
}
