//! Short summaries keep the denominator next to each reported sample.
//! All field-level evidence and per-code counts are in JSON.
use super::{Text, field};
use agent_run_tracker::store::{
    EndDeclaration,
    metrics::{Coverage, Estimate, Metric, Quality},
};
use std::collections::BTreeMap;

impl Text {
    fn metric_state<T>(&self, metric: &Metric<T>) -> String {
        let (key, code) = match metric.estimate {
            Estimate::Exact(_) => ("metric-exact", "exact"),
            Estimate::LowerBound(_) => ("metric-lower-bound", "lower_bound"),
            Estimate::Unknown => ("unknown", "unknown"),
            Estimate::NotApplicable => ("metric-na", "not_applicable"),
        };
        if self.pretty {
            self.lang.text(key)
        } else {
            code.to_owned()
        }
    }

    pub(super) fn metric_duration(&self, metric: &Metric<u64>) -> String {
        match metric.estimate {
            Estimate::Exact(n) => self.number(n),
            Estimate::LowerBound(n) if self.pretty => format!("≥{}", self.number(n)),
            Estimate::LowerBound(n) => format!("lower_bound({n})"),
            _ => self.metric_state(metric),
        }
    }

    pub(super) fn metric_summary(&mut self, c: &Coverage, id: Option<&str>) {
        if c.harness.sample.eligible == 0 && id.is_none() {
            return;
        }
        let scope = id.map(|s| format!("{}  ", field(s))).unwrap_or_default();
        let tokens = self.metric_state(&c.total_tokens);
        let requests = self.metric_state(&c.requests);
        let cost = self.metric_state(&c.estimated_cost_usd);
        let fraction = |m: &Metric<usize>| {
            let s = &m.sample;
            if s.eligible == 0 {
                self.metric_state(m)
            } else {
                format!("{}/{}", self.number(s.measured), self.number(s.eligible))
            }
        };
        let tools = fraction(&c.tool_results);
        let latency = fraction(&c.requests_with_latency);
        let model = fraction(&c.model);
        let message = if self.pretty {
            msg!(
                self.lang,
                "metric-summary",
                tokens = tokens,
                requests = requests,
                cost = cost,
                tools = tools,
                latency = latency,
                model = model
            )
        } else {
            format!(
                "requests={requests} tokens={tokens} cost={cost} tool_results={tools} latency={latency} model={model}"
            )
        };
        self.row("Metrics", format!("{scope}{message}"));
    }

    pub(super) fn end_declaration(&mut self, end: &EndDeclaration) {
        if end.tool_gaps.is_empty() {
            return;
        }
        let reasons = field(end.gap_reason.as_deref().unwrap_or_default());
        let attempts = counts(&end.tool_gaps);
        let at = end.ended_at_ms;
        let completeness = field(&end.completeness);
        let line = if self.pretty {
            msg!(
                self.lang,
                "original-end",
                at = at,
                completeness = completeness,
                reasons = reasons,
                attempts = attempts
            )
        } else {
            format!(
                "ended_at_ms={at} completeness={completeness} gap_reason={reasons} attempts={attempts}"
            )
        };
        self.row("  Original end", line);
    }

    pub(super) fn model_sample(&mut self, id: &str, q: &Quality) {
        let id = field(id);
        let used = self.number(q.eligible_requests);
        let total = self.number(q.observed_requests);
        let missing = self.number(q.unattributed_requests);
        let reasons = counts(&q.excluded);
        let line = if self.pretty {
            msg!(
                self.lang,
                "model-sample",
                id = id,
                used = used,
                total = total,
                missing = missing,
                reasons = reasons
            )
        } else {
            format!("id={id} verified={used}/{total} unattributed={missing} excluded={reasons}")
        };
        self.row("Model sample", line);
    }
}

fn counts(map: &BTreeMap<impl AsRef<str>, usize>) -> String {
    if map.is_empty() {
        return "0".to_owned();
    }
    map.iter()
        .map(|(code, n)| format!("{}={n}", field(code.as_ref())))
        .collect::<Vec<_>>()
        .join(",")
}
