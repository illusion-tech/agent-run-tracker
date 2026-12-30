//! Verified Codex 0.179.0 root threads. A process is a sequence of increments
//! except for the first emission, which can include a previous process.
//! The raw endpoint is never inferred from the reconciled workload.
use crate::identity::{
    CODEX_CLI, CODEX_DESKTOP, Claim, DesktopRecord, ExecutionDigest, PublicAnchor, RecordKey,
};
use crate::schema::{EventEnvelope, EventPayload, ExecutionFact};
use crate::usage::{self, Bounds, Fields};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const HARNESS: &str = "openai/codex/cli";
pub const VERSION: &str = "0.179.0";
pub const KEYS: &[&str] = &["kind", "scope", "launch", "reading"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Primary {
    #[serde(rename = "codex_cli_jsonl")]
    Cli,
    #[serde(rename = "codex_desktop_jsonl")]
    Native,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub instance: PublicAnchor,
    pub cli_thread: PublicAnchor,
    pub native_thread: PublicAnchor,
    pub primary: Primary,
    pub meter: PublicAnchor,
}

impl Scope {
    pub fn root(instance: &str, thread: &str, primary: Primary) -> Self {
        let instance = crate::observations::instance(crate::execution::CODEX, instance);
        let cli_thread = PublicAnchor::derive(CODEX_CLI, thread);
        let native_thread = PublicAnchor::derive(CODEX_DESKTOP, thread);
        let meter = Self::identity(&instance, &cli_thread, &native_thread);
        Self {
            instance,
            cli_thread,
            native_thread,
            primary,
            meter,
        }
    }

    fn identity(
        instance: &PublicAnchor,
        cli: &PublicAnchor,
        native: &PublicAnchor,
    ) -> PublicAnchor {
        PublicAnchor::derive("codex-root-0.179.0", &format!("{instance}:{cli}:{native}"))
    }

    pub fn launch(&self, id: &str) -> PublicAnchor {
        PublicAnchor::derive("codex-process", &format!("{}:{id}", self.meter))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub scope: Scope,
    pub launch: PublicAnchor,
    pub reading: Reading,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "observation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reading {
    Exec {
        execution: String,
        turns: Vec<Turn>,
    },
    Fresh {},
    Resume {
        predecessor: PublicAnchor,
        prefix_included: bool,
    },
    /// The complete independently enumerated native interval. An optional
    /// independent whole-Run list closes counts only against a matching set.
    Rollout {
        requests: Vec<Request>,
    },
    Inventory {
        started_at_ms: i64,
        ended_at_ms: i64,
        members: Vec<PublicAnchor>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub ordinal: u64,
    pub fields: Fields,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub ordinal: u64,
    pub response: PublicAnchor,
    pub fields: Fields,
    pub remote_compaction: bool,
}

impl Request {
    pub fn key(&self, scope: &Scope) -> RecordKey {
        RecordKey::CodexDesktop {
            anchor: scope.meter.clone(),
            record: DesktopRecord::Position(self.ordinal),
        }
    }
}

fn valid_fields(f: Fields) -> bool {
    f.iter().flatten().all(|&n| i64::try_from(n).is_ok())
        && usage::usage_of(f).validate_subset_invariants().is_ok()
}

impl Fact {
    pub fn valid(&self) -> bool {
        self.scope.meter
            == Scope::identity(
                &self.scope.instance,
                &self.scope.cli_thread,
                &self.scope.native_thread,
            )
            && match &self.reading {
                Reading::Exec { execution, turns } => {
                    ExecutionDigest::parse(execution).is_ok()
                        && !turns.is_empty()
                        && turns.windows(2).all(|w| w[0].ordinal < w[1].ordinal)
                        && turns
                            .iter()
                            .all(|t| t.ordinal > 0 && valid_fields(t.fields))
                }
                Reading::Fresh {} => true,
                Reading::Resume { predecessor, .. } => predecessor != &self.launch,
                Reading::Rollout { requests } => {
                    !requests.is_empty()
                        && requests.windows(2).all(|w| w[0].ordinal < w[1].ordinal)
                        && requests
                            .iter()
                            .all(|r| r.ordinal > 0 && valid_fields(r.fields))
                }
                Reading::Inventory {
                    started_at_ms,
                    ended_at_ms,
                    members,
                } => {
                    started_at_ms <= ended_at_ms
                        && !members.is_empty()
                        && members.windows(2).all(|w| w[0] < w[1])
                }
            }
    }

    // One owner per launch, one successor per endpoint, one zero per meter.
    // The secondary record has its own native claims, never another owner.
    pub(crate) fn claims(&self) -> Vec<Claim> {
        let mut claims = vec![];
        let scope = &self.scope;
        match &self.reading {
            Reading::Exec { execution, turns } => {
                if scope.primary == Primary::Cli {
                    claims.push(Claim::Record(format!("launch:{}", self.launch)));
                }
                if let Ok(execution) = ExecutionDigest::parse(execution) {
                    claims.push(Claim::Record(format!(
                        "exec:{}:{}",
                        scope.meter,
                        execution.as_str()
                    )));
                    claims.extend(turns.iter().map(|t| {
                        Claim::Record(
                            RecordKey::CodexCli {
                                anchor: scope.meter.clone(),
                                execution: execution.clone(),
                                ordinal: t.ordinal,
                            }
                            .encode(),
                        )
                    }));
                }
            }
            Reading::Inventory { .. } => (),
            Reading::Fresh {} => claims.push(Claim::Record(format!("zero:{}", scope.meter))),
            Reading::Resume { predecessor, .. } => {
                claims.push(Claim::Record(format!("next:{predecessor}")))
            }
            Reading::Rollout { requests, .. } => {
                if scope.primary == Primary::Native {
                    claims.push(Claim::Record(format!("launch:{}", self.launch)));
                }
                for request in requests {
                    claims.push(Claim::Record(request.key(scope).encode()));
                    claims.push(Claim::Message {
                        source: CODEX_DESKTOP.to_owned(),
                        message: format!("{}:{}", scope.instance, request.response),
                    });
                }
            }
        }
        claims
    }
}

pub fn fact(event: &EventEnvelope) -> Option<&Fact> {
    match &event.payload {
        EventPayload::ExecutionEvidence {
            fact: ExecutionFact::CodexMeter(f),
        } => Some(f),
        _ => None,
    }
}

/// A meter is a Codex CLI source even if a T3 launch uses the same provider.
pub(crate) fn check_entry(
    harness: Option<&str>,
    runtime: Option<&str>,
    version: Option<&str>,
) -> Result<(), &'static str> {
    if harness != Some(HARNESS) {
        return Err("invalid_codex_entry");
    }
    if runtime.is_some_and(|r| r != crate::execution::CODEX)
        || version.is_some_and(|v| v != VERSION)
    {
        return Err("conflicting_codex_meter");
    }
    Ok(())
}

pub(crate) fn check_run(records: &HashMap<String, EventEnvelope>) -> Result<(), &'static str> {
    if !records.values().any(|e| fact(e).is_some()) {
        return Ok(());
    }
    let mut harness = None;
    let mut declaration = None;
    let mut start = None;
    let mut end = None;
    let mut cutoffs = vec![];
    let mut ledger = Ledger::default();
    for event in records.values() {
        match &event.payload {
            EventPayload::RunStarted {
                harness_id,
                started_at_ms,
                ..
            } => {
                harness = Some(harness_id.as_str());
                start = Some(*started_at_ms);
            }
            EventPayload::RunEnded { ended_at_ms, .. } => end = Some(*ended_at_ms),
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::CodexMeter(f),
            } => {
                if let Reading::Inventory {
                    started_at_ms,
                    ended_at_ms,
                    ..
                } = &f.reading
                {
                    cutoffs.push((*started_at_ms, *ended_at_ms));
                }
                ledger.insert(&event.run_id, f)?;
            }
            EventPayload::ExecutionEvidence {
                fact:
                    ExecutionFact::Outcome(_)
                    | ExecutionFact::MemberChange(_)
                    | ExecutionFact::WorkResult(_)
                    | ExecutionFact::BackfillImport(_)
                    | ExecutionFact::HostedBackfillImport(_)
                    | ExecutionFact::RunRegistration(_),
            } => (),
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::RootRuntimeDeclared(root),
            } => declaration = Some(root),
            EventPayload::RequestCompleted { .. }
            | EventPayload::DesktopUsage { .. }
            | EventPayload::ExecutionEvidence { .. } => return Err("conflicting_codex_meter"),
            _ => (),
        }
    }
    check_entry(
        harness,
        declaration.map(|r| r.runtime_id.as_str()),
        declaration.and_then(|r| r.runtime_version.as_deref()),
    )?;
    if cutoffs.iter().any(|t| Some(*t) != start.zip(end)) {
        return Err("invalid_inventory_scope");
    }
    ledger.project().map(|_| ())
}

#[derive(Default)]
struct Process {
    owner: String,
    scope: Option<Scope>,
    exec: Option<(String, Vec<Turn>)>,
    start: Option<Reading>,
    rollout: Option<Vec<Request>>,
    inventories: Vec<Vec<PublicAnchor>>,
}

#[derive(Default)]
pub struct Ledger {
    processes: BTreeMap<PublicAnchor, Process>,
    claims: HashSet<String>,
}

impl Ledger {
    pub fn insert(&mut self, run: &str, f: &Fact) -> Result<(), &'static str> {
        if !f.valid() || f.claims().iter().any(|c| !self.claims.insert(c.key())) {
            return Err("conflicting_codex_meter");
        }
        let p = self.processes.entry(f.launch.clone()).or_default();
        if p.scope.is_none() {
            p.scope = Some(f.scope.clone());
            p.owner = run.to_owned();
        }
        if p.scope.as_ref() != Some(&f.scope) || p.owner != run {
            return Err("conflicting_codex_owner");
        }
        let duplicate = match &f.reading {
            Reading::Exec { execution, turns } => {
                p.exec.replace((execution.clone(), turns.clone())).is_some()
            }
            Reading::Fresh {} | Reading::Resume { .. } => {
                p.start.replace(f.reading.clone()).is_some()
            }
            Reading::Inventory { members, .. } => {
                p.inventories.push(members.clone());
                false
            }
            Reading::Rollout { requests, .. } => p.rollout.replace(requests.clone()).is_some(),
        };
        if duplicate {
            return Err("conflicting_codex_launch");
        }
        Ok(())
    }

    pub(crate) fn proof(&self, owner: &str) -> crate::request_coverage::RunProof {
        let mut proof = crate::request_coverage::RunProof::default();
        let mut bindings = HashMap::new();
        let mut inventories = Vec::new();
        for p in self.processes.values().filter(|p| p.owner == owner) {
            proof.requires_manifest = true;
            let (Some(requests), Some(scope)) = (&p.rollout, &p.scope) else {
                return proof;
            };
            for r in requests {
                bindings.insert((&scope.meter, &r.response), r.key(scope).encode());
            }
            inventories.extend(p.inventories.iter().map(|list| (&scope.meter, list)));
        }
        let mut unmeasured = HashSet::new();
        for (meter, members) in inventories {
            // A Run inventory can name another launch. Resolve the union
            // only after collecting every process on this meter.
            proof.manifests.push(
                members
                    .iter()
                    .map(|id| {
                        bindings.get(&(meter, id)).cloned().unwrap_or_else(|| {
                            unmeasured.insert((meter, id));
                            id.to_string()
                        })
                    })
                    .collect(),
            );
        }
        proof.unmeasured_requests = unmeasured.len();
        proof
    }

    /// Whole-Run coverage after staging the selected process. Context Runs
    /// may affect the endpoint but never contribute members here.
    pub fn coverage(&self, owner: &str) -> crate::request_coverage::RequestCounts {
        let mut seen = crate::request_coverage::RequestCoverage::default();
        for p in self.processes.values().filter(|p| p.owner == owner) {
            if let (Some(requests), Some(scope)) = (&p.rollout, &p.scope) {
                for r in requests {
                    seen.observe_record(&r.key(scope).encode());
                }
            }
        }
        seen.for_runs([&self.proof(owner)])
    }

    fn check(&self) -> Result<(), &'static str> {
        let mut primaries = HashMap::new();
        for p in self.processes.values() {
            let scope = p.scope.as_ref().ok_or("missing_codex_scope")?;
            if primaries
                .insert(&scope.meter, scope.primary)
                .is_some_and(|prior| prior != scope.primary)
            {
                return Err("conflicting_codex_meter");
            }
            if (scope.primary == Primary::Cli && p.exec.is_none())
                || (scope.primary == Primary::Native && p.rollout.is_none())
                || (!p.inventories.is_empty() && p.rollout.is_none())
                || (p.start.is_some() && p.exec.is_none())
            {
                return Err("missing_primary_source");
            }
        }
        Ok(())
    }

    /// Follow the verified chain in causal order, including predecessors
    /// supplied after their successors. No clocks, file order or recursion.
    pub fn project(&self) -> Result<BTreeMap<PublicAnchor, Projection>, &'static str> {
        self.check()?;
        let mut result = BTreeMap::<PublicAnchor, Projection>::new();
        for launch in self.processes.keys() {
            let mut stack = vec![];
            let mut cursor = launch;
            while !result.contains_key(cursor) {
                let Some(p) = self.processes.get(cursor) else {
                    break;
                };
                stack.push((cursor, p));
                if stack.len() > self.processes.len() {
                    return Err("cyclic_codex_predecessor");
                }
                let Some(Reading::Resume { predecessor, .. }) = &p.start else {
                    break;
                };
                if let Some(prev) = self.processes.get(predecessor)
                    && prev.scope != p.scope
                {
                    return Err("conflicting_codex_scope");
                }
                cursor = predecessor;
            }
            for (id, p) in stack.into_iter().rev() {
                let prev = if let Some(Reading::Resume { predecessor, .. }) = &p.start {
                    result.get(predecessor).map(|row| row.endpoint)
                } else {
                    None
                };
                result.insert(id.clone(), p.project(prev)?);
            }
        }
        Ok(result)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Projection {
    pub owner: String,
    pub endpoint: Fields,
    pub workload: Bounds,
    pub rows: Vec<(String, Bounds)>,
    pub gaps: Vec<&'static str>,
}

fn sum(a: Bounds, b: Bounds) -> Result<Bounds, &'static str> {
    for (x, y) in a.lower.iter().zip(b.lower) {
        if x.unwrap_or_default() + y.unwrap_or_default() > i64::MAX as u64 {
            return Err("codex_usage_overflow");
        }
    }
    Ok(a.add(&b))
}

fn disclosed(fields: Fields) -> Bounds {
    Bounds {
        exact: fields,
        lower: fields,
    }
}

impl Process {
    fn project(&self, prev: Option<Fields>) -> Result<Projection, &'static str> {
        let scope = self.scope.as_ref().ok_or("missing_codex_scope")?;
        let mut row = Projection {
            owner: self.owner.clone(),
            endpoint: Fields::default(),
            workload: Bounds::default(),
            rows: Vec::new(),
            gaps: vec![],
        };
        let mut cli_key = None;
        if let Some((execution, turns)) = &self.exec {
            let first = &turns[0];
            cli_key = Some(
                RecordKey::CodexCli {
                    anchor: scope.meter.clone(),
                    ordinal: first.ordinal,
                    execution: ExecutionDigest::parse(execution)
                        .map_err(|_| "invalid_execution")?,
                }
                .encode(),
            );
            let mut delta = first.fields;
            let mut end = first.fields;
            for i in 0..usage::FIELDS {
                let n = first.fields[i];
                match self.start {
                    Some(Reading::Fresh {}) => (),
                    Some(Reading::Resume {
                        prefix_included, ..
                    }) => {
                        let base = prev.and_then(|v| v[i]);
                        if prefix_included {
                            delta[i] = n.zip(base).and_then(|(n, b)| n.checked_sub(b));
                            end[i] = delta[i].and(n);
                        } else {
                            end[i] = n
                                .zip(base)
                                .and_then(|(n, b)| n.checked_add(b))
                                .filter(|&n| i64::try_from(n).is_ok());
                        }
                    }
                    _ => {
                        delta[i] = None;
                        end[i] = None;
                    }
                }
            }
            // A rollback can also break subset constraints in the difference.
            for (total, subset) in [
                (usage::INPUT, usage::CACHE_READ),
                (usage::INPUT, usage::CACHE_WRITE),
                (usage::OUTPUT, usage::REASONING),
            ] {
                if delta[subset].zip(delta[total]).is_some_and(|(s, t)| s > t) {
                    delta[subset] = None;
                    end[subset] = None;
                }
            }
            let mut work = disclosed(delta).project(usage::Semantics::ANY).0;
            let mut endpoint = disclosed(end);
            for t in &turns[1..] {
                work = sum(work, disclosed(t.fields).project(usage::Semantics::ANY).0)?;
                endpoint = sum(endpoint, disclosed(t.fields))?;
            }
            row.endpoint = endpoint.exact;
            row.workload = work;
            if self.start.is_none()
                || delta
                    .iter()
                    .zip(first.fields)
                    .any(|(d, f)| d.is_none() && f.is_some())
            {
                row.gaps.push("missing_initial_baseline");
            }
            if [usage::INPUT, usage::OUTPUT]
                .iter()
                .any(|&i| work.exact[i].is_none())
                && row.gaps.is_empty()
            {
                row.gaps.push("missing_usage");
            }
        }

        if let Some(requests) = &self.rollout {
            let mut covered = Bounds::zero();
            let mut omitted = Bounds::zero();
            let mut all = Bounds::zero();
            for req in requests {
                let b = disclosed(req.fields).project(usage::Semantics::ANY).0;
                all = sum(all, b)?;
                if req.remote_compaction {
                    omitted = sum(omitted, b)?;
                } else {
                    covered = sum(covered, b)?;
                }
                row.rows.push((req.key(scope).encode(), b));
            }
            // The independently complete interval can supply missing fields,
            // even when the CLI origin is unresolved. It cannot supply an endpoint.
            row.gaps.clear();
            if self.exec.is_some() {
                let mut extra = Bounds::zero();
                for i in 0..usage::FIELDS {
                    let mut amount = crate::request_coverage::tokens::Constraint::default();
                    amount.include(row.workload.lower[i], row.workload.exact[i]);
                    amount.include(covered.lower[i], covered.exact[i]);
                    let conflict = amount.conflict;
                    if conflict {
                        all.exact[i] = None;
                        if !row.gaps.contains(&"usage_field_conflict") {
                            row.gaps.push("usage_field_conflict");
                        }
                        for (_, b) in &mut row.rows {
                            b.exact[i] = None;
                        }
                    }
                    // If the two accounts disagree on inclusion, adding the
                    // claimed omission again would inflate even the lower bound.
                    let cli_bound = match (row.workload.lower[i], omitted.lower[i]) {
                        (Some(n), Some(m)) if !conflict => Some(n + m),
                        (n, _) => n,
                    };
                    if let Some(n) = cli_bound
                        && all.lower[i].is_none_or(|v| v < n)
                    {
                        // A stronger aggregate bound has no per-response allocation.
                        extra.exact[i] = None;
                        extra.lower[i] = Some(n - all.lower[i].unwrap_or(0));
                        all.lower[i] = Some(n);
                    }
                }
                if extra.lower.iter().any(Option::is_some) {
                    // Only disjoint token growth is additive. A residual cache
                    // or reasoning count refines the same process totals.
                    // The residual itself is not an independent usage record.
                    row.rows.push((cli_key.ok_or("missing_exec")?, extra));
                }
            }
            row.workload = all;
            if [usage::INPUT, usage::OUTPUT]
                .iter()
                .any(|&i| all.exact[i].is_none())
                && row.gaps.is_empty()
            {
                row.gaps.push("missing_usage");
            }
        } else {
            row.rows
                .push((cli_key.ok_or("missing_exec")?, row.workload));
            row.gaps.push("codex_compaction_unverified");
        }
        Ok(row)
    }
}

/// Include only the same meters from other Run files. Never project their
/// work onto the caller's Run. A malformed predecessor cannot prove continuity.
pub fn add_context(
    ledger: &mut Ledger,
    repos: &std::path::Path,
    owners: &HashSet<String>,
) -> Result<(), String> {
    context(ledger, repos, owners, Context::Ownership)
}

enum Context {
    Ownership,
    Report,
}

pub(crate) fn add_report_context(
    ledger: &mut Ledger,
    repos: &std::path::Path,
    owners: &HashSet<String>,
) -> Result<(), String> {
    context(ledger, repos, owners, Context::Report)
}

fn context(
    ledger: &mut Ledger,
    repos: &std::path::Path,
    owners: &HashSet<String>,
    view: Context,
) -> Result<(), String> {
    use crate::layout::{ReadLayout, repo_sources, report_sources};
    let scopes: HashSet<_> = ledger
        .processes
        .values()
        .filter_map(|p| p.scope.as_ref().map(|s| s.meter.clone()))
        .collect();
    if scopes.is_empty() {
        return Ok(());
    }
    let mut layout = ReadLayout::new(repos);
    let files = match view {
        Context::Ownership => repo_sources(&mut layout, None),
        Context::Report => report_sources(&mut layout, None),
    }
    .map_err(|err| err.into_message())?;
    for file in files.runs {
        let owner = file
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid_run")?;
        if owners.contains(owner) {
            continue;
        }
        let raw = std::fs::read_to_string(&file).map_err(|_| "unreadable_run")?;
        // Context records supply endpoints, never local measurements.
        if !raw.contains("codex_meter") && !raw.contains("\\u") {
            continue;
        }
        let mut checker = crate::rules::RunChecker::new(owner);
        let mut relevant = false;
        for (i, line) in raw
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
        {
            let event: EventEnvelope = serde_json::from_str(line).map_err(|_| "invalid_run")?;
            checker.push(i + 1, &event);
            if let Some(f) = fact(&event)
                && scopes.contains(&f.scope.meter)
            {
                if !crate::rules::record_violations(&event).is_empty() {
                    return Err("invalid_meter_context".into());
                }
                ledger.insert(owner, f)?;
                relevant = true;
            }
        }
        if relevant && !checker.finish().is_empty() {
            return Err("invalid_meter_context".into());
        }
    }
    Ok(())
}
