//! Reconcile Desktop per-response consumption with cumulative snapshots.

use crate::schema::NormalizedUsage;

#[derive(Default)]
enum Coverage {
    #[default]
    Detailed,
    SnapshotOnlyGrowth,
    AwaitingConfirmation,
}

/// One rollout-wide counter, independent of changes to the active model.
/// Responses advance the covered high-water mark immediately. A later
/// token_count can only contribute previously uncovered growth.
#[derive(Default)]
pub(super) struct Totals {
    coverage: Coverage,
    covered: NormalizedUsage,
    saw_snapshot: bool,
    saw_response: bool,
}

impl Totals {
    pub(super) fn account(&mut self, usage: &NormalizedUsage) -> Result<(), String> {
        fn add(sum: &mut Option<u64>, value: Option<u64>) -> Result<(), String> {
            if let Some(v) = value {
                *sum = Some(
                    sum.unwrap_or(0)
                        .checked_add(v)
                        .filter(|&n| n <= i64::MAX as u64)
                        .ok_or("Codex Desktop token 计数溢出")?,
                );
            }
            Ok(())
        }
        let c = &mut self.covered;
        add(&mut c.input_tokens, usage.input_tokens)?;
        add(&mut c.output_tokens, usage.output_tokens)?;
        add(
            &mut c.cache_read_input_tokens,
            usage.cache_read_input_tokens,
        )?;
        add(
            &mut c.cache_write_input_tokens,
            usage.cache_write_input_tokens,
        )?;
        add(
            &mut c.reasoning_output_tokens,
            usage.reasoning_output_tokens,
        )?;
        self.saw_response = true;
        if matches!(self.coverage, Coverage::SnapshotOnlyGrowth) {
            self.coverage = Coverage::AwaitingConfirmation;
        }
        Ok(())
    }

    pub(super) fn snapshot(
        &mut self,
        total: NormalizedUsage,
        fresh: bool,
        selected: bool,
    ) -> Result<Option<(NormalizedUsage, bool)>, String> {
        total.validate_subset_invariants()?;
        if [
            total.input_tokens,
            total.output_tokens,
            total.cache_read_input_tokens,
            total.cache_write_input_tokens,
            total.reasoning_output_tokens,
        ]
        .into_iter()
        .flatten()
        .any(|v| v > i64::MAX as u64)
        {
            return Err("Codex Desktop token 计数溢出".into());
        }
        let first = !self.saw_snapshot;
        self.saw_snapshot = true;
        let c = &mut self.covered;
        // A request following already-counted aggregate growth might be
        // delayed evidence for those same tokens. Require a covering total
        // before charging both, independent of how often the file is replayed.
        if matches!(self.coverage, Coverage::AwaitingConfirmation)
            && total.input_tokens >= c.input_tokens
            && total.output_tokens >= c.output_tokens
        {
            self.coverage = Coverage::Detailed;
        }
        // A first observation in a resumed slice can include old consumption.
        // Keep it only as a baseline. Responses remain valid independently.
        let zero_origin = first && fresh && !self.saw_response;
        let unknown_origin = first && !zero_origin;
        let mut missing = false;
        let mut advance = |prev: &mut Option<u64>, next: Option<u64>, primary: bool| {
            let next = next?;
            let before = *prev;
            *prev = Some(before.unwrap_or(0).max(next));
            if zero_origin {
                Some(next)
            } else if unknown_origin || before.is_none() {
                missing |= primary && next > before.unwrap_or(0);
                None
            } else {
                Some(next.saturating_sub(before?))
            }
        };
        let mut delta = NormalizedUsage {
            input_tokens: advance(&mut c.input_tokens, total.input_tokens, true),
            output_tokens: advance(&mut c.output_tokens, total.output_tokens, true),
            cache_read_input_tokens: advance(
                &mut c.cache_read_input_tokens,
                total.cache_read_input_tokens,
                false,
            ),
            cache_write_input_tokens: advance(
                &mut c.cache_write_input_tokens,
                total.cache_write_input_tokens,
                false,
            ),
            reasoning_output_tokens: advance(
                &mut c.reasoning_output_tokens,
                total.reasoning_output_tokens,
                false,
            ),
        };
        let grew = delta.input_tokens.unwrap_or(0) > 0 || delta.output_tokens.unwrap_or(0) > 0;
        if !selected || (!grew && !missing) {
            return Ok(None);
        }
        if grew && !matches!(self.coverage, Coverage::AwaitingConfirmation) {
            self.coverage = Coverage::SnapshotOnlyGrowth;
        }
        // A split first reported after several requests can cover more than
        // the residual. It cannot be attributed to this interval.
        fn subset(field: &mut Option<u64>, parent: Option<u64>) {
            if field.is_some_and(|n| parent.is_none_or(|p| n > p)) {
                *field = None;
            }
        }
        subset(&mut delta.cache_read_input_tokens, delta.input_tokens);
        subset(&mut delta.cache_write_input_tokens, delta.input_tokens);
        subset(&mut delta.reasoning_output_tokens, delta.output_tokens);
        Ok(Some((delta, missing)))
    }

    pub(super) fn finish(&self) -> Result<(), String> {
        if matches!(self.coverage, Coverage::AwaitingConfirmation) {
            return Err("Codex Desktop 累计用量与后续响应可能重叠 (ambiguous_usage_overlap)，请等待覆盖两者的快照并核对 Run 边界".into());
        }
        Ok(())
    }
}
