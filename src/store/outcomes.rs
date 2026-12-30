//! Resolve outcomes once per observed request or attempt. Never turn a
//! legacy default, a usage record or a successful Run into a terminal.
use super::{RecordKind, TelemetryDb, breakdown::Amount, links, measurements::Measurement};
use crate::{
    codex_meter::Reading,
    identity::PublicAnchor,
    observations,
    outcomes::{Fact, Outcome, States},
    schema::ExecutionFact,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Bucket {
    pub requests: usize,
    pub tokens: Option<u64>,
    pub observed_tokens: Option<u64>,
}

impl Bucket {
    pub(super) fn add(&mut self, amount: Amount) {
        self.tokens = if self.requests == 0 {
            amount.tokens
        } else {
            self.tokens
                .zip(amount.tokens)
                .and_then(|(a, b)| a.checked_add(b))
        };
        if let Some(value) = amount.tokens.or(amount.observed_tokens) {
            self.observed_tokens = Some(
                self.observed_tokens
                    .unwrap_or_default()
                    .saturating_add(value),
            );
        }
        self.requests += 1;
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Rate {
    pub numerator: usize,
    pub denominator: usize,
    pub unknown: usize,
    pub pending: usize,
    pub conflicts: usize,
    pub sample_only: bool,
    pub rate: Option<f64>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Tools {
    pub logical_calls: usize,
    pub attempts: usize,
    pub confirmed: usize,
    pub results: BTreeMap<Outcome, usize>,
    pub unlinked_attempts: usize,
    pub timed_attempts: usize,
    pub cumulative_ms: Option<u64>,
    pub timing_conflicts: usize,
    pub unresolved_results: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Retries {
    pub request_retries: Option<usize>,
    pub request_tokens: Option<u64>,
    pub tool_retries: Option<usize>,
    pub run_redos: Option<usize>,
    pub redo_tokens: Option<u64>,
    pub intersection_tokens: Option<u64>,
    pub union_tokens: Option<u64>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Report {
    pub requests: BTreeMap<Outcome, Bucket>,
    pub success_rate: Rate,
    pub tools: Tools,
    pub retries: Retries,
    pub planner_latency_ms: Option<u64>,
}

#[derive(Default)]
struct Request {
    states: States,
    retry: bool,
    earliest_start: Option<i64>,
    missing_start: bool,
    latency: Option<u64>,
}
#[derive(Default)]
struct Attempt {
    request: Option<PublicAnchor>,
    key: Option<String>,
    retry: bool,
    states: States,
    starts: BTreeSet<i64>,
    ends: BTreeSet<i64>,
}

#[derive(Default)]
pub(super) struct Accumulator {
    report: Report,
    pub(super) missing_desktop_results: usize,
    requests: HashMap<String, Request>,
    tools: HashMap<String, (Outcome, bool)>,
    intervals: HashMap<String, Vec<(i64, i64)>>,
    retries: BTreeSet<String>,
    tokens: HashMap<String, u64>,
}

fn single(values: &BTreeSet<i64>) -> Option<i64> {
    if values.len() == 1 {
        values.first().copied()
    } else {
        None
    }
}

impl Accumulator {
    fn tool_result(
        &mut self,
        run: &str,
        state: Outcome,
        count: usize,
        start: Option<i64>,
        end: Option<i64>,
    ) {
        let tools = &mut self.report.tools;
        tools.attempts += count;
        tools.confirmed += usize::from(state.confirmed()) * count;
        tools.unresolved_results += usize::from(!state.resolved_tool()) * count;
        *tools.results.entry(state).or_default() += count;
        if let (Some(start), Some(end)) = (start, end) {
            if end < start {
                tools.timing_conflicts += 1;
                return;
            }
            self.intervals
                .entry(run.to_owned())
                .or_default()
                .push((start, end));
            tools.timed_attempts += 1;
            tools.cumulative_ms = Some(
                tools
                    .cumulative_ms
                    .unwrap_or_default()
                    .saturating_add(end.abs_diff(start)),
            );
        }
    }

    /// A native attempt has one ordinal entity, even with several observations.
    /// Exclude these rows from the separate pass over other adapters' timings.
    fn load_desktop(&mut self, db: &TelemetryDb, run: &str) -> rusqlite::Result<()> {
        let mut query = db.conn.prepare_cached(
            "SELECT substr(tool_call_id, length(run_id)+2), status, started_at_ms, ended_at_ms,
                    attempt_count, gap_reason FROM tool_calls
             WHERE run_id=?1 AND parent_tool_call_id IS NULL AND desktop_stage IS NOT NULL",
        )?;
        let mut rows = query.query([run])?;
        while let Some(row) = rows.next()? {
            let state = match row.get::<_, String>(1)?.as_str() {
                "pending" => Outcome::Pending,
                "succeeded" => Outcome::Succeeded,
                "failed" => Outcome::Failed,
                "timedout" => Outcome::TimedOut,
                "cancelled" => Outcome::Cancelled,
                _ => Outcome::Unknown,
            };
            self.tools.insert(row.get(0)?, (state, false));
            let count: usize = row.get(4)?;
            // Use the current row. A later text result clears the absence of
            // output even when it cannot establish a terminal status.
            if state == Outcome::Unknown
                && super::declares_gap(
                    row.get::<_, Option<String>>(5)?.as_deref(),
                    "missing_tool_result",
                )
            {
                self.missing_desktop_results += count;
            }
            self.report.tools.logical_calls += 1;
            self.report.tools.unlinked_attempts += count;
            self.tool_result(run, state, count, row.get(2)?, row.get(3)?);
        }
        Ok(())
    }

    pub fn load(&mut self, db: &TelemetryDb, run: &str) -> Result<(), String> {
        self.load_desktop(db, run).map_err(|e| e.to_string())?;
        let mut requests = HashMap::<PublicAnchor, Request>::new();
        let mut attempts = HashMap::<PublicAnchor, Attempt>::new();
        let mut calls = BTreeSet::new();
        for fact in db.observations(run, false)? {
            let attempt_key=matches!(&fact, ExecutionFact::Outcome(f) if matches!(f.as_ref(),Fact::ToolAttempt{..}))
                .then(||fact.clone().event(run,0).ingest_event_id);
            let ExecutionFact::Outcome(f) = fact else {
                continue;
            };
            match *f {
                Fact::RequestResult { subject, state, .. } => {
                    requests.entry(subject).or_default().states.observe(state)
                }
                Fact::RequestRetry { next, .. } => requests.entry(next).or_default().retry = true,
                Fact::ToolAttempt {
                    attempt,
                    call,
                    request,
                    ..
                } => {
                    let a = attempts.entry(attempt).or_default();
                    a.request = request.clone();
                    a.key = attempt_key;
                    self.report.tools.logical_calls += usize::from(calls.insert(call));
                    self.report.tools.unlinked_attempts += usize::from(request.is_none());
                }
                Fact::T3Run(_)
                | Fact::CodexChildHistory(_)
                | Fact::CodexToolPosition { .. }
                | Fact::CodexTurn { .. } => (),
                Fact::ToolRetry { next, .. } => {
                    attempts.entry(next).or_default().retry = true;
                    *self.report.retries.tool_retries.get_or_insert(0) += 1;
                }
                Fact::ToolResult {
                    exit,
                    attempt,
                    state,
                    started_at_ms,
                    ended_at_ms,
                } => {
                    let a = attempts.entry(attempt).or_default();
                    a.states.observe_tool(state, exit);
                    a.starts.extend(started_at_ms);
                    a.ends.extend(ended_at_ms);
                }
            }
        }
        for a in attempts.into_values() {
            if let Some(subject) = a.request {
                let r = requests.entry(subject).or_default();
                if let Some(start) = single(&a.starts) {
                    r.earliest_start = Some(r.earliest_start.map_or(start, |s| s.min(start)));
                } else {
                    r.missing_start = true;
                }
            }
            let state = a.states.resolve(Outcome::Pending);
            if let Some(key) = a.key {
                self.tools.insert(key, (state, a.retry));
            }
            self.tool_result(run, state, 1, single(&a.starts), single(&a.ends));
            if a.starts.len() > 1 || a.ends.len() > 1 {
                self.report.tools.timing_conflicts += 1;
            }
        }
        if requests.is_empty() {
            return Ok(());
        }
        let read = || -> rusqlite::Result<_> {
            let mut stmt = db.conn.prepare_cached(
                "SELECT m.subject,m.entity,m.runtime_id,r.started_at_ms
                FROM hosted_members m JOIN requests r ON r.request_id=m.entity WHERE m.owner=?1",
            )?;
            stmt.query_map([run], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        };
        for (subject, entity, runtime, start) in read().map_err(|e| e.to_string())? {
            if let Some(mut r) =
                requests.remove(&PublicAnchor::parse(&subject).map_err(|_| "invalid_subject")?)
            {
                // Every slot needs an unambiguous start. The first
                // paired tool then bounds the original planner latency.
                if runtime == crate::execution::ANTIGRAVITY_RUNTIME
                    && !r.missing_start
                    && let Some((s, e)) = start.zip(r.earliest_start)
                    && e >= s
                {
                    r.latency = Some(e.abs_diff(s));
                }
                self.requests.insert(entity, r);
            }
        }
        if !requests.is_empty() {
            for (_, f) in db.meter_facts(Some(run))? {
                if let Reading::Rollout { requests: members } = f.reading {
                    for m in members {
                        let id = observations::subject(
                            &f.scope.instance,
                            &f.scope.native_thread,
                            m.response.as_str(),
                        );
                        if let Some(r) = requests.remove(&id) {
                            self.requests.insert(m.key(&f.scope).entity(run), r);
                        }
                    }
                }
            }
        }
        if !requests.is_empty() {
            return Err("unbound_outcome".into());
        }
        Ok(())
    }

    pub(super) fn member_state(
        &self,
        record: &str,
        measurement: Option<&Measurement>,
    ) -> (Outcome, bool) {
        match measurement {
            Some(m) => self
                .requests
                .get(&m.request_id)
                .map(|r| (r.states.resolve(Outcome::Unknown), r.retry)),
            None => self.tools.get(record).copied(),
        }
        .unwrap_or((Outcome::Unknown, false))
    }

    pub(super) fn tools(&self) -> &Tools {
        &self.report.tools
    }

    pub fn intervals(&mut self, run: &str) -> Vec<(i64, i64)> {
        self.intervals.remove(run).unwrap_or_default()
    }

    /// Prefer the native measurement. Only fill a missing latency with
    /// an independently verified planner interval for this request.
    pub fn observe(&mut self, run: &str, m: &Measurement) -> Option<u64> {
        if m.kind != RecordKind::Request {
            return None;
        }
        let r = self.requests.remove(&m.request_id).unwrap_or_default();
        let state = r.states.resolve(Outcome::Unknown);
        let amount = Amount::from_bounds(m.row.usage.unwrap_or_default());
        self.report.requests.entry(state).or_default().add(amount);
        let rate = &mut self.report.success_rate;
        rate.numerator += usize::from(state == Outcome::Succeeded);
        rate.denominator += usize::from(state.confirmed());
        rate.unknown += usize::from(state == Outcome::Unknown);
        rate.pending += usize::from(state == Outcome::Pending);
        rate.conflicts += usize::from(state == Outcome::Conflict);
        let key = links::request_ref(run, &m.request_id);
        // Bound Codex deltas use request scope, outside the v1
        // run_self selection. Never change existing #103 digests.
        if (m.splittable
            || (m.hosted_models.is_some() && !m.missing_baseline && !m.row.scope.is_tree()))
            && let Some(n) = amount.tokens
        {
            self.tokens.insert(key.clone(), n);
        }
        if r.retry {
            self.retries.insert(key);
        }
        m.request_latency_ms.or_else(|| {
            let ms = r.latency?;
            let sum = self.report.planner_latency_ms.get_or_insert(0);
            *sum = sum.saturating_add(ms);
            Some(ms)
        })
    }

    pub fn finish(mut self, known: bool, redo: links::Redo) -> Report {
        let rate = &mut self.report.success_rate;
        rate.sample_only = !known || rate.pending + rate.unknown + rate.conflicts > 0;
        if rate.denominator != 0 {
            rate.rate = Some(rate.numerator as f64 / rate.denominator as f64);
        }
        let sum = |mut keys: std::collections::btree_set::Iter<'_, String>| {
            keys.try_fold(0u64, |total, key| total.checked_add(*self.tokens.get(key)?))
        };
        let retries = &mut self.report.retries;
        retries.run_redos = (redo.count > 0).then_some(redo.count);
        retries.redo_tokens = redo.tokens;
        if !self.retries.is_empty() {
            retries.request_retries = Some(self.retries.len());
            retries.request_tokens = sum(self.retries.iter());
            if let Some(members) = redo.members
                && retries.request_tokens.is_some()
                && redo.tokens.is_some()
                && members
                    .iter()
                    .all(|(key, value)| self.tokens.get(key) == Some(value))
            {
                let keys = members.into_keys().collect::<BTreeSet<_>>();
                if sum(keys.iter()) == redo.tokens {
                    retries.intersection_tokens = sum((&keys & &self.retries).iter());
                    retries.union_tokens = sum((&keys | &self.retries).iter());
                }
            }
        }
        self.report
    }
}

impl TelemetryDb {
    /// Every start and end stated for each observed tool attempt of a Run,
    /// by member key. Conflicting results keep all their times.
    pub(super) fn attempt_times(&self, run: &str) -> Result<HashMap<String, Vec<i64>>, String> {
        let mut keys = Vec::new();
        let mut times = HashMap::<PublicAnchor, Vec<i64>>::new();
        for fact in self.observations(run, false)? {
            let ExecutionFact::Outcome(f) = &fact else {
                continue;
            };
            match f.as_ref() {
                Fact::ToolAttempt { attempt, .. } => {
                    keys.push((fact.clone().event(run, 0).ingest_event_id, attempt.clone()));
                }
                Fact::ToolResult {
                    attempt,
                    started_at_ms,
                    ended_at_ms,
                    ..
                } => times
                    .entry(attempt.clone())
                    .or_default()
                    .extend(started_at_ms.iter().chain(ended_at_ms)),
                _ => (),
            }
        }
        Ok(keys
            .into_iter()
            .map(|(key, attempt)| (key, times.get(&attempt).cloned().unwrap_or_default()))
            .collect())
    }

    pub fn run_outcomes(&self, run: &str, known: bool) -> Result<Report, String> {
        let mut acc = Accumulator::default();
        acc.load(self, run)?;
        for item in self.measurements(run)? {
            acc.observe(run, &item);
        }
        Ok(acc.finish(known, links::Redo::default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcomes::State;

    #[test]
    fn attempt_times_use_the_member_key_and_keep_every_stated_time() {
        let run = "run_01k6z8f7q2w9x4m3n5p6q7r8sa";
        let anchor = |name: &str| PublicAnchor::derive("art-test", name);
        use crate::codex_meter::{self as meter, Primary, Reading, Scope};
        let scope = Scope::root("test", "thread", Primary::Native);
        let owner =
            crate::outcomes::scope(&scope.instance, &scope.native_thread, &scope.native_thread);
        let attempt = |name: &str| Fact::ToolAttempt {
            scope: owner.clone(),
            call: anchor(&format!("call-{name}")),
            attempt: anchor(name),
            request: None,
        };
        let result = |name: &str, started_at_ms, ended_at_ms| Fact::ToolResult {
            attempt: anchor(name),
            state: State::Succeeded,
            exit: None,
            started_at_ms,
            ended_at_ms,
        };
        let events: Vec<_> = [
            attempt("timed"),
            result("timed", Some(100), Some(110)),
            result("timed", Some(90), None),
            attempt("pending"),
        ]
        .into_iter()
        .map(|f| ExecutionFact::Outcome(Box::new(f)).event(run, 5))
        .collect();
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert_eq!(db.ingest_events(&events).unwrap_err(), "invalid_tool_scope");
        let rollout = ExecutionFact::CodexMeter(Box::new(meter::Fact {
            launch: scope.launch("process"),
            scope,
            reading: Reading::Rollout {
                requests: vec![meter::Request {
                    ordinal: 1,
                    response: anchor("response"),
                    fields: [Some(0); crate::usage::FIELDS],
                    remote_compaction: false,
                }],
            },
        }))
        .event(run, 4);
        db.ingest_events(&[rollout]).unwrap();
        assert_eq!(
            db.ingest_events(&events).unwrap_err(),
            "invalid_codex_entry"
        );
        // Supply the missing CLI entry before retrying the same batch.
        use crate::schema::{
            Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode,
            MetricScope, Provenance, RunRole,
        };
        let entry = EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: format!("art_cli:{run}:run_started"),
            native_event_id: None,
            run_id: run.into(),
            recorded_at_ms: Some(1),
            payload: EventPayload::RunStarted {
                parent_run_id: None,
                role: RunRole::Implementation,
                harness_id: meter::HARNESS.into(),
                harness_version: meter::VERSION.into(),
                base_oid: None,
                service_tier: None,
                started_at_ms: 1,
                provenance: Provenance {
                    source: "art_cli".into(),
                    producer_instance_id: run.into(),
                    source_anchor: None,
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::RunSelf,
                    completeness: Completeness::Complete,
                    gap_reason: None,
                    adapter_version: "test".into(),
                },
            },
        };
        db.ingest_events(&[entry]).unwrap();
        db.ingest_events(&events).unwrap();
        let mut times = db.attempt_times(run).unwrap();
        assert_eq!(times.len(), 2);
        let mut timed = times.remove(&events[0].ingest_event_id).unwrap();
        timed.sort_unstable();
        assert_eq!(timed, [90, 100, 110]);
        assert!(times[&events[3].ingest_event_id].is_empty());
    }
}
