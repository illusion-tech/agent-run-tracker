use super::{
    Coverage, Metric, Sample,
    collect::{Evidence, Field},
};
use crate::{
    coverage,
    pricing::ReportedCostBasis,
    request_coverage::{RequestCounts, RequestGap},
    store::details::TokenEvidence,
};

#[derive(Clone, Copy, Default)]
pub(in crate::store) struct Selection {
    pub partial: bool,
    pub mixed_units: bool,
}

impl Sample {
    fn ensure(&mut self, code: &str) {
        self.reasons.entry(code.to_owned()).or_insert(1);
    }

    fn duration(mut self, sum: u128) -> Metric<u64> {
        let value = u64::try_from(sum).ok().filter(|_| self.measured > 0);
        if self.measured > 0 && value.is_none() {
            self.reason("duration_overflow", 1);
        }
        let exact = self.measured == self.eligible && self.reasons.is_empty();
        self.metric(value.filter(|_| exact), value)
    }
}

impl Evidence {
    pub fn project(
        &self,
        proof: &coverage::Coverage<'_>,
        requests: &RequestCounts,
        selection: Selection,
    ) -> Coverage {
        let mut usage = self.sample(Field::Usage);
        usage.reason("unmeasured_run", proof.unmeasured_runs.len());
        if selection.partial {
            usage.ensure("incomplete_selection");
        }
        let amounts = TokenEvidence::new(proof.totals, selection.partial);
        let token = |key, get: fn(&super::super::TokenCounts) -> Option<u64>| {
            let mut sample = self.sample(key);
            let exact = get(&amounts.exact);
            if selection.mixed_units {
                sample.ensure("token_basis_mismatch");
                return sample.metric(None, None);
            }
            if exact.is_none() {
                sample.include(&usage);
                // cover emits a code once per affected Run, joint counters
                // once per selection. Each warning contributes one occurrence.
                for warning in &proof.warnings {
                    if let Some((code, _)) = warning.split_once(':')
                        && code != "coverage_choice_truncated"
                    {
                        sample.reason(code, 1);
                    }
                }
                if sample.reasons.is_empty() && sample.eligible > 0 {
                    sample.ensure("incomplete_usage");
                }
            }
            sample.metric(exact, amounts.observed.as_ref().and_then(get))
        };

        let amounts_cost = proof
            .cost
            .as_ref()
            .map(|c| c.to_evidence(None))
            .unwrap_or_default();
        let mut cost = self.sample(Field::Cost);
        let exact_cost = amounts_cost
            .estimated_cost_usd
            .filter(|_| !selection.partial);
        if exact_cost.is_none() {
            cost.include(&usage);
            for code in &amounts_cost.pricing_gaps {
                cost.ensure(code);
            }
            for warning in &proof.cost_warnings {
                if let Some((code, _)) = warning.split_once(':') {
                    cost.reason(code, 1);
                }
            }
            if amounts_cost.cost_basis == Some(ReportedCostBasis::Mixed) {
                cost.ensure("mixed_cost_bases");
            }
        }
        let cost_by_basis = amounts_cost
            .cost_by_basis
            .iter()
            .map(|(&key, c)| {
                let mut sample = self.bases.get(&key).cloned().unwrap_or_default();
                let exact = c.estimated_cost_usd.filter(|_| !selection.partial);
                if exact.is_none() {
                    sample.include(&usage);
                    if sample.reasons.is_empty() {
                        sample.ensure("incomplete_cost");
                    }
                }
                (key, sample.metric(exact, c.observed_estimated_cost_usd))
            })
            .collect();
        let basis = self.sample(Field::CostBasis);
        let known_basis = amounts_cost
            .cost_basis
            .filter(|b| *b != ReportedCostBasis::Unknown && basis.measured == basis.eligible);

        let mut count = self.sample(Field::Requests);
        count.eligible = requests.observed_request_count;
        count.measured = requests.observed_request_count;
        for gap in &requests.gaps {
            count.ensure(match gap {
                RequestGap::MissingManifest => "missing_manifest",
                RequestGap::MissingT3Turn => "missing_t3_turn",
                RequestGap::MissingCompactionResponse => "missing_compaction_response",
                RequestGap::ConflictingManifests => "conflicting_manifests",
                RequestGap::MissingMembers => "missing_members",
                RequestGap::UnexpectedMembers => "unexpected_members",
                RequestGap::UnresolvedIdentity => "unresolved_identity",
                RequestGap::InvalidManifest => "invalid_manifest",
            });
        }
        if selection.partial {
            count.ensure("incomplete_selection");
        }
        let exact_count = requests.exact_request_count.filter(|_| !selection.partial);
        if exact_count.is_some() {
            count.reasons.clear();
        }
        let mut latency = self.sample(Field::Latency);
        if exact_count.is_none() {
            latency.ensure("request_count_unknown");
        }
        // Durations total the selection. The counts still describe the
        // observed sample, even when another work item is unmeasured.
        let duration_sample = |mut sample: Sample| {
            if selection.partial {
                sample.ensure("incomplete_selection");
            }
            sample
        };
        let mut api = duration_sample(self.sample(Field::Api));
        if proof.api.is_some_and(|value| value.exact.is_none()) {
            api.ensure("incomplete_api_coverage");
        }
        let api_exact = proof
            .api
            .and_then(|v| v.exact)
            .filter(|_| api.measured == api.eligible && !selection.partial);
        let timing = duration_sample(self.sample(Field::ToolTime));

        Coverage {
            requests: count.metric(
                exact_count,
                (requests.observed_request_count > 0).then_some(requests.observed_request_count),
            ),
            input_tokens: token(Field::Input, |t| t.input_tokens),
            uncached_input_tokens: token(Field::UncachedInput, |t| t.uncached_input_tokens),
            cache_read_input_tokens: token(Field::CacheRead, |t| t.cache_read_input_tokens),
            cache_write_input_tokens: token(Field::CacheWrite, |t| t.cache_write_input_tokens),
            output_tokens: token(Field::Output, |t| t.output_tokens),
            reasoning_output_tokens: token(Field::Reasoning, |t| t.reasoning_output_tokens),
            total_tokens: token(Field::Total, |t| t.total_tokens),
            estimated_cost_usd: cost.metric(exact_cost, amounts_cost.observed_estimated_cost_usd),
            cost_basis: basis.metric(known_basis, None),
            cost_by_basis,
            tool_results: self.sample(Field::ToolResult).count(),
            tool_cumulative_time_ms: timing.clone().duration(self.cumulative),
            tool_active_time_ms: timing.duration(self.active),
            request_latency_sum_ms: duration_sample(latency.clone()).duration(self.latency),
            requests_with_latency: latency.count(),
            run_api_duration_ms: api.metric(api_exact, proof.api.map(|v| v.lo)),
            reported_wall_ms: duration_sample(self.sample(Field::Wall)).duration(self.wall),
            reported_wait_ms: duration_sample(self.sample(Field::Wait)).duration(self.wait),
            harness: self.sample(Field::Harness).count(),
            runtime: self.sample(Field::Runtime).count(),
            model: self.sample(Field::Model).count(),
            provider_model: self.sample(Field::ProviderModel).count(),
        }
    }
}
