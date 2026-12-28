//! Build the ownership sets before measuring them. A tree record can
//! describe descendants, so a boundary through its subtree is a boundary
//! through the evidence, even if every Run has a different ID.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{Member, Observed, Outcome, Row, Slice, TreeObservation};
use crate::coverage::{RunNode, RunUsage, cover, walk_forest};
use crate::schema::{EventEnvelope, EventPayload};
use crate::store::{
    TelemetryDb,
    breakdown::Amount,
    details::{ModelKey, RunInfo},
    measurements::{TaskCounters, counter_ties},
    metrics,
};
use crate::usage::{FIELDS, INPUT, OUTPUT};

pub(super) struct Snapshot {
    cutoff: i64,
    pub late: bool,
    pub(super) earliest: HashMap<String, i64>,
}

impl Snapshot {
    pub fn new(cutoff: i64) -> Self {
        Self {
            cutoff,
            late: false,
            earliest: HashMap::new(),
        }
    }

    pub fn observe(&mut self, e: &EventEnvelope, local: bool) {
        let (start, end) = match &e.payload {
            EventPayload::RunStarted { started_at_ms, .. } => (Some(*started_at_ms), None),
            EventPayload::RunEnded { ended_at_ms, .. } => (None, Some(*ended_at_ms)),
            EventPayload::RequestCompleted {
                started_at_ms,
                ended_at_ms,
                ..
            }
            | EventPayload::ToolCallCompleted {
                started_at_ms,
                ended_at_ms,
                ..
            } => (*started_at_ms, *ended_at_ms),
            _ => match crate::outcomes::fact(e) {
                Some(crate::outcomes::Fact::ToolResult {
                    started_at_ms,
                    ended_at_ms,
                    ..
                }) => (*started_at_ms, *ended_at_ms),
                _ => (None, None),
            },
        };
        self.late |= [e.recorded_at_ms, start, end]
            .into_iter()
            .flatten()
            .any(|t| t >= self.cutoff);
        // Cross-repository counter context affects the cutoff, never the
        // membership or the start of a local Run with the same ID.
        if local && let Some(t) = start.into_iter().chain(end).min().or(e.recorded_at_ms) {
            if let Some(first) = self.earliest.get_mut(&e.run_id) {
                *first = (*first).min(t);
            } else {
                self.earliest.insert(e.run_id.clone(), t);
            }
        }
    }
}

#[derive(Default)]
struct Links {
    owners: BTreeSet<usize>,
    external: bool,
    before_entry: bool,
    abandoned: bool,
}

#[derive(Default)]
struct Selection<'a> {
    runs: Vec<&'a RunInfo>,
    incomplete: bool,
}

// Measurements are read once. API timing is independent of delivery clocks.
#[derive(Default)]
pub(super) struct Population<'a> {
    counters: TaskCounters<'a>,
    samples: HashMap<&'a str, metrics::Evidence>,
    models: HashMap<&'a str, crate::store::evidence::ModelEvidence>,
    members: HashMap<&'a str, crate::request_coverage::RequestCoverage>,
    tree_members: HashMap<&'a str, crate::request_coverage::RequestCoverage>,
    usage: HashMap<&'a str, RunUsage>,
    direct: HashMap<&'a str, RunUsage>,
    identity: HashMap<&'a str, BTreeSet<Observed>>,
    trees: HashMap<&'a str, BTreeSet<TreeObservation>>,
    baseline_gaps: HashSet<&'a str>,
    abandoned: HashSet<&'a str>,
    covered: Vec<usize>,
    links: Vec<Links>,
    runs: &'a [RunInfo],
}

fn node(r: &RunInfo) -> RunNode<'_> {
    RunNode {
        run_id: &r.row.run_id,
        parent_run_id: r.parent_run_id.as_deref(),
        missing_usage: r.missing_usage,
    }
}

impl<'a> Population<'a> {
    pub fn load(
        db: &TelemetryDb,
        runs: &'a [RunInfo],
        tasks: &BTreeMap<&str, (usize, &Member)>,
        snapshot: &Snapshot,
    ) -> Result<Self, String> {
        let mut p = Self {
            runs,
            ..Self::default()
        };
        // A conservative upper limit, before any addition in the coverage
        // forest. Reject an unrepresentable sum rather than wrapping it.
        let mut linked = HashSet::<&str>::new();
        let mut limits = [0_u64; FIELDS];
        let ties = counter_ties(runs);
        for run in runs {
            let id = run.row.run_id.as_str();
            let mut links = Links {
                abandoned: true,
                ..Links::default()
            };
            for task in &run.row.task_ids {
                if let Some(&(i, m)) = tasks.get(task.as_str()) {
                    linked.insert(task);
                    links.owners.insert(i);
                    links.abandoned &= m.outcome == Outcome::Abandoned;
                    links.before_entry |= snapshot.earliest.get(id).is_none_or(|&t| t < m.entry_ms);
                } else {
                    links.external = true;
                }
            }
            if !links.owners.is_empty() {
                if links.abandoned {
                    p.abandoned.insert(id);
                }
                let identities = p.identity.entry(id).or_default();
                let records = db.measurements(id)?;
                let mut collector = metrics::Collector::default();
                collector.read(db, run, &records)?;
                p.samples.insert(id, collector.finish().0);
                for mut record in records {
                    if record.hosted_models.is_some() {
                        p.models.entry(id).or_default().observe(&record);
                    }
                    let members = if record.row.scope.is_tree() {
                        &mut p.tree_members
                    } else {
                        &mut p.members
                    };
                    record.observe_request(members.entry(id).or_default());
                    let key = ModelKey::from_label(&record);
                    if record.missing_baseline {
                        p.baseline_gaps.insert(id);
                    }
                    let row = &record.row;
                    if let Some(b) = row.usage {
                        for (i, sum) in limits.iter_mut().enumerate() {
                            *sum = sum
                                .checked_add(b.lower[i].max(b.exact[i]).unwrap_or(0))
                                .ok_or("token overflow")?;
                        }
                        limits[INPUT]
                            .checked_add(limits[OUTPUT])
                            .ok_or("token overflow")?;
                    }
                    if row.scope.is_tree() {
                        p.trees.entry(id).or_default().insert(TreeObservation {
                            model: key.model_id,
                            effort: key.effort,
                            kind: key.kind,
                        });
                    } else {
                        identities.insert(Observed {
                            role: run.row.role.clone(),
                            harness: run.harness_id.clone(),
                            model: key.model_id,
                            effort: key.effort,
                            kind: Some(key.kind),
                        });
                        p.direct.entry(id).or_default().push(row.clone());
                    }
                    // Direct diagnostic subsets retain their own bounds.
                    // Only complete Run selections can use a joint proof.
                    if ties {
                        p.counters.collect(run, &mut record);
                    }
                    p.usage.entry(id).or_default().push(record.row);
                }
                if identities.is_empty() {
                    identities.insert(Observed {
                        role: run.row.role.clone(),
                        harness: run.harness_id.clone(),
                        model: None,
                        effort: None,
                        kind: None,
                    });
                }
            }
            p.links.push(links);
        }
        for (task, &(i, _)) in tasks {
            if linked.contains(task) {
                // Count work items, not links. Each task appears once here.
                p.covered.push(i);
            }
        }
        Ok(p)
    }

    // Partition the forest into singletons and maximal subtrees rooted
    // at a tree reading. Walking through unselected nodes prevents a
    // missing intermediate task link from hiding a crossing.
    fn blocks(&self) -> Vec<Vec<usize>> {
        let nodes: Vec<_> = self.runs.iter().map(node).collect();
        let mut descendants = vec![None; nodes.len()];
        let mut blocks = Vec::new();
        walk_forest(&nodes, &self.usage, |i, parent| {
            let inherited = parent.and_then(|p| descendants[p]);
            let block = inherited.unwrap_or_else(|| {
                blocks.push(Vec::new());
                blocks.len() - 1
            });
            blocks[block].push(i);
            if inherited.is_some() || self.trees.contains_key(nodes[i].run_id) {
                descendants[i] = Some(block);
            }
        });
        blocks
    }

    fn link(&self, row: &mut Row, run: &RunInfo) {
        let id = run.row.run_id.as_str();
        row.linked_runs += 1;
        row.observed.extend(self.identity[id].iter().cloned());
        if let Some(tree) = self.trees.get(id) {
            row.tree_observed.extend(tree.iter().cloned());
        }
        if self.baseline_gaps.contains(id) {
            row.warnings.insert("missing_initial_baseline");
        }
        if run.ended_at_ms.is_none() {
            row.warnings.insert("unfinished_run");
        }
    }

    pub fn summarize(
        &self,
        db: &TelemetryDb,
        all: &mut Row,
        rows: &mut [Row],
        mixed: bool,
    ) -> Result<(Slice, Slice), String> {
        for &i in &self.covered {
            rows[i].with_runs += 1;
            all.with_runs += 1;
        }
        let mut included = Selection::default();
        let mut groups: Vec<Selection<'_>> = rows.iter().map(|_| Selection::default()).collect();
        let (mut cross, mut outside) = (Vec::new(), Vec::new());
        let mut outside_links = 0;
        for block in self.blocks() {
            if block.len() == 1 && self.links[block[0]].owners.is_empty() {
                continue;
            }
            let mut unlinked = Vec::new();
            let mut owners = BTreeSet::new();
            let (mut external, mut early) = (false, false);
            let mut selected = Vec::new();
            for i in block {
                let link = &self.links[i];
                external |= link.external || link.owners.is_empty();
                early |= link.before_entry;
                if link.owners.is_empty() {
                    unlinked.push(&self.runs[i]);
                    continue;
                }
                let run = &self.runs[i];
                self.link(all, run);
                selected.push(run);
                for &g in &link.owners {
                    owners.insert(g);
                    self.link(&mut rows[g], run);
                }
            }
            if selected.is_empty() {
                continue;
            }
            if external || early {
                included.incomplete = true;
                // Keep unselected intermediates as empty nodes for the
                // exposure calculation. Removing one would detach its
                // children and could charge both the tree and its leaves.
                outside.extend(unlinked);
                outside_links += selected.len();
                let note = |row: &mut Row| {
                    if early {
                        row.warnings.insert("entry_boundary");
                    }
                    if external {
                        row.warnings.insert("outside_cohort");
                    }
                };
                note(all);
                for &g in &owners {
                    groups[g].incomplete = true;
                    note(&mut rows[g]);
                }
                outside.extend(selected);
                continue;
            }
            included.runs.extend(&selected);
            if owners.len() == 1 {
                if let Some(&g) = owners.first() {
                    groups[g].runs.extend(selected);
                }
            } else {
                for g in owners {
                    groups[g].incomplete = true;
                    rows[g].warnings.insert("cross_group_unallocated");
                }
                cross.extend(selected);
            }
        }
        self.measure(db, all, &included, mixed)?;
        for (row, selection) in rows.iter_mut().zip(&groups) {
            self.measure(db, row, selection, false)?;
        }
        let selection = metrics::Selection {
            partial: false,
            mixed_units: mixed,
        };
        let mut exposure = self.slice(db, &outside, false, selection)?;
        exposure.runs = outside_links;
        Ok((self.slice(db, &cross, false, selection)?, exposure))
    }

    fn measure(
        &self,
        db: &TelemetryDb,
        row: &mut Row,
        selection: &Selection<'a>,
        mixed: bool,
    ) -> Result<(), String> {
        let runs = &selection.runs;
        if row.with_runs < row.items {
            row.warnings.insert("missing_run_evidence");
        }
        let partial = selection.incomplete
            || row.with_runs < row.items
            || row.open > 0
            || row.warnings.contains("unfinished_run");
        let mut totals = self.slice(
            db,
            runs,
            false,
            metrics::Selection {
                partial,
                mixed_units: mixed,
            },
        )?;
        row.warnings.append(&mut totals.warnings);
        if !mixed && !runs.is_empty() {
            if totals.amount.tokens.is_none() {
                row.warnings.insert("usage_incomplete");
            }
            if partial && let Some(n) = totals.amount.tokens.take() {
                totals.amount.observed_tokens = Some(n);
            }
        }
        if !runs.is_empty() && partial {
            totals.cost.estimated_cost_usd = None;
            for basis_cost in totals.cost.cost_by_basis.values_mut() {
                basis_cost.estimated_cost_usd = None;
            }
        }
        row.included = totals;
        let subset = |select: &dyn Fn(&RunInfo) -> bool| {
            let chosen: Vec<_> = runs.iter().copied().filter(|r| select(r)).collect();
            self.slice(
                db,
                &chosen,
                true,
                metrics::Selection {
                    partial: false,
                    mixed_units: mixed,
                },
            )
        };
        row.failed_or_cancelled = subset(&|r| {
            matches!(
                r.row.status.as_deref(),
                Some("failed" | "cancelled" | "aborted")
            )
        })?;
        row.no_commit_reviews = subset(&|r| r.row.role == "review" && r.row.commit_count == 0)?;
        row.abandoned_only = subset(&|r| self.abandoned.contains(r.row.run_id.as_str()))?;
        Ok(())
    }

    fn slice(
        &self,
        db: &TelemetryDb,
        runs: &[&'a RunInfo],
        direct: bool,
        selection: metrics::Selection,
    ) -> Result<Slice, String> {
        let mut result = Slice {
            runs: runs.len(),
            ..Slice::default()
        };
        if runs.is_empty() && !selection.partial {
            return Ok(result);
        }
        let mut members = crate::request_coverage::RequestCoverage::default();
        for run in runs {
            let id = run.row.run_id.as_str();
            if let Some(seen) = self.members.get(id) {
                members.include_observations(seen);
            }
            if let Some(models) = self.models.get(id) {
                result.model_evidence.include(models);
            }
            if !direct && let Some(seen) = self.tree_members.get(id) {
                members.include_observations(seen);
            }
        }
        let nodes: Vec<_> = runs.iter().copied().map(node).collect();
        let coverage = if direct {
            cover(&nodes, &self.direct)
        } else {
            self.counters.cover_selection(db, &nodes, &self.usage)?
        };
        if direct {
            // A filtered direct-only slice has no independent inventory.
            result.request_coverage = members.resolve();
        } else {
            let mut evidence = metrics::Evidence::default();
            for run in runs {
                if let Some(sample) = self.samples.get(run.row.run_id.as_str()) {
                    evidence.include(sample);
                }
            }
            result.request_coverage = evidence.requests(&members, runs.iter().map(|r| &r.proof));
            if selection.partial {
                result.request_coverage.mark_incomplete();
            }
            result.metric_coverage =
                Some(evidence.project(&coverage, &result.request_coverage, selection));
            result.model_quality = Some(evidence.quality);
        }
        let mut record_warnings = |messages: Vec<String>| {
            for message in messages {
                if let Some((code, _)) = message.split_once(':') {
                    match code {
                        "partial_subtree_coverage" => {
                            result.warnings.insert("partial_subtree_coverage");
                        }
                        "coverage_bounds_conflict" => {
                            result.warnings.insert("coverage_bounds_conflict");
                        }
                        _ => {
                            result.warnings.insert("coverage_gap");
                        }
                    }
                }
            }
        };
        if !selection.mixed_units {
            record_warnings(coverage.warnings);
            record_warnings(coverage.cost_warnings);
            // Absence alone weakens the total only outside tree coverage.
            // Direct slices pass no tree readings, so require their own evidence.
            result.amount = Amount::from_bounds(if coverage.unmeasured_runs > 0 {
                coverage.totals.unknown()
            } else {
                coverage.totals
            });
        } else {
            record_warnings(coverage.cost_warnings);
        }
        let registry = agent_run_registry::pricelist().ok();
        result.cost = coverage
            .cost
            .map(|c| {
                let c = if coverage.unmeasured_runs > 0 {
                    c.into_unknown()
                } else {
                    c
                };
                c.to_evidence(registry)
            })
            .unwrap_or_default();
        Ok(result)
    }
}
