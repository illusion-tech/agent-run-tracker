//! Reuse the desktop reader's native joins without publishing its ordinal-only
//! completion records. Output content and tool names never enter this projection.
use super::{Call, Diagnostics, HostedScope, HostedTools, Position, Rollout, ToolKey, ToolStatus};
use crate::outcomes::{self, Fact, Outcome, State, States};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Results(BTreeMap<u64, BTreeSet<(State, Option<i64>)>>);

impl Results {
    // A notification's arrival time cannot establish the command's duration.
    pub(super) fn command(&mut self, ordinal: u64, status: ToolStatus) {
        self.0
            .entry(ordinal)
            .or_default()
            .insert((status.into(), None));
    }

    pub(super) fn poll(&mut self, call: &Call) {
        self.0
            .entry(call.at.ordinal)
            .or_default()
            .insert((State::NonterminalPoll, None));
    }
    pub(super) fn add(&mut self, call: &Call, at: Position, status: ToolStatus, pending: bool) {
        // A timestamp on a statusless output is not a verified completion time.
        let result = if pending && status == ToolStatus::Unknown {
            (State::Pending, None)
        } else {
            (
                status.into(),
                at.ms.filter(|_| status != ToolStatus::Unknown),
            )
        };
        self.0.entry(call.at.ordinal).or_default().insert(result);
    }
}

impl Rollout<'_> {
    pub(super) fn project_tools(
        &self,
        scope: &HostedScope,
        diag: &mut Diagnostics,
    ) -> Option<HostedTools> {
        let mut tools = HostedTools::default();
        for (key, call) in &self.calls {
            let ordinal = call.at.ordinal;
            if !self.filter.includes(ordinal) {
                continue;
            }
            // The public attempt key has no tool-kind component. Check the
            // other namespace even when its initiation is in another range.
            let (id, other) = match key {
                ToolKey::Call(id) => (id, ToolKey::WebSearch(id.clone())),
                ToolKey::WebSearch(id) => (id, ToolKey::Call(id.clone())),
                ToolKey::Position(_) => return None,
            };
            if id.trim() != id
                || id.is_empty()
                || id.len() > 512
                || id.chars().any(char::is_control)
                || self.calls.contains_key(&other)
            {
                return None;
            }
            let logical = outcomes::call(&scope.scope, id);
            let attempt = outcomes::native_attempt(&logical);
            tools.facts.push(Fact::ToolAttempt {
                scope: scope.scope.clone(),
                call: logical,
                attempt: attempt.clone(),
                request: None,
            });
            let thread = self.public_anchor.as_ref()?;
            tools.facts.push(Fact::CodexToolPosition {
                thread: thread.clone(),
                log: scope.log.clone(),
                ordinal,
                attempt: attempt.clone(),
                desktop_call: Some(key.desktop_call(thread)?),
            });
            let mut results = self
                .observations
                .0
                .get(&ordinal)
                .cloned()
                .unwrap_or_default();
            if let Some(result) = call.outcome {
                results.insert((result.status.into(), result.ended_at_ms));
            }
            if results.is_empty() {
                results.insert((State::Pending, None));
            }
            // Finalization can collapse an explicit pending and an
            // indeterminate observation into the same immutable fact.
            if self.filter.finalize && results.remove(&(State::Pending, None)) {
                results.insert((State::Unknown, None));
            }
            let start = call.started_at_ms.filter(|&s| s >= 0);
            let mut states = States::default();
            let mut seen = BTreeSet::new();
            for (state, end) in results {
                let end = end.filter(|&e| e >= start.unwrap_or(0));
                if !seen.insert((state, end)) {
                    continue;
                }
                states.observe(state);
                tools.facts.push(Fact::ToolResult {
                    attempt: attempt.clone(),
                    state,
                    exit: None,
                    started_at_ms: start,
                    ended_at_ms: end,
                });
            }
            tools.attempts += 1;
            match states.resolve(Outcome::Pending) {
                Outcome::NonterminalPoll => tools.nonterminal_polls += 1,
                Outcome::Pending => diag.pending_tools += 1,
                Outcome::Unknown => tools.unknown += 1,
                Outcome::Conflict => tools.conflicts += 1,
                _ => (),
            }
        }
        Some(tools)
    }
}
