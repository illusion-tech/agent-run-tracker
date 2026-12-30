//! Plan a recovery twice, once against a disposable preview and once
//! under the ingest lock. Only Batch::begin persists the new intent.
use super::{
    Adapter, Bounds, CliError, Entry, GlobalOpts, Intent, Path, PathBuf, Segment, Serialize, Value,
    Window, bytes_digest, error, json, verify,
};

/// The selection binds both the journal and what the Run files prove.
/// The same intent can have different outcomes across a crash.
#[derive(PartialEq, Serialize)]
pub(in crate::checkpoint) struct Recovery {
    key: String,
    verified: Vec<Bounds>,
    deferred: Vec<Bounds>,
}

impl Recovery {
    pub(in crate::checkpoint) fn summary(&self) -> Option<Value> {
        (!self.verified.is_empty() || !self.deferred.is_empty())
            .then(|| json!({"verified":self.verified,"deferred":self.deferred}))
    }
}

impl Entry {
    pub(in crate::checkpoint) fn prepare(
        &mut self,
        root: &Path,
        repo: &str,
        files: &[PathBuf],
        window: &Window,
        cli: &GlobalOpts,
    ) -> Result<Option<Recovery>, CliError> {
        self.verify_runs(root, repo).map_err(|c| error(cli, c))?;
        // A forward window may return to a source absent from the last
        // intent. Check every applicable prefix, only for supplied files.
        let mut prior = vec![&self.sources, &self.deferred.sources];
        if let Some(intent) = &self.in_flight {
            prior.push(&intent.window.sources);
        }
        verify(files, &window.sources, &prior).map_err(|c| error(cli, c))?;
        let recovery = self
            .recover(root, repo, window)
            .map_err(|c| error(cli, c))?;
        // Recovered segments also constrain the new window's bindings.
        self.check_owners(window, cli)?;
        Ok(recovery)
    }

    fn recover(
        &mut self,
        root: &Path,
        repo: &str,
        window: &Window,
    ) -> Result<Option<Recovery>, &'static str> {
        if self.in_flight.is_none() && self.deferred.is_empty() {
            return Ok(None);
        }
        let mut plan = Recovery {
            key: bytes_digest(
                &serde_json::to_vec(&(&self.in_flight, &self.deferred))
                    .expect("serializable recovery"),
            ),
            verified: vec![],
            deferred: vec![],
        };
        let Some(mut intent) = self.in_flight.take() else {
            return Ok(Some(plan));
        };
        if self.scope.adapter != Adapter::T3 {
            intent.check_replay(window)?;
            return Ok(Some(plan));
        }
        if let Some(expected) = intent.prepared.take() {
            let next = intent
                .window
                .segments
                .get(intent.committed)
                .ok_or("checkpoint_unavailable")?;
            let path = crate::resolve_run_file(root, repo, &next.year_month, &next.run_id)
                .map_err(|_| "checkpoint_run_changed")?;
            let raw = std::fs::read_to_string(path).map_err(|_| "checkpoint_run_changed")?;
            if expected.matches_prefix(raw.as_bytes()) {
                self.records.insert(next.run_id.clone(), expected);
                self.verify_record(&next.run_id, &raw)?;
                intent.committed += 1;
            }
        }
        let segments = &intent.window.segments;
        let verified = segments
            .get(..intent.committed)
            .ok_or("checkpoint_unavailable")?;
        if verified
            .iter()
            .any(|s| !self.records.contains_key(&s.run_id))
        {
            return Err("checkpoint_run_changed");
        }
        plan.verified = verified.iter().map(|s| s.range).collect();
        // An interrupted suffix may only be set aside by a preview
        // strictly beyond the entire batch. An overlapping retry must
        // still include each unwritten segment, in order and in full.
        if intent.committed < segments.len() {
            let forward = segments
                .last()
                .zip(window.segments.first())
                .is_some_and(|(old, new)| old.range.last < new.range.first);
            if forward {
                for segment in &segments[intent.committed..] {
                    plan.deferred.push(segment.range);
                    self.deferred.remove_range(segment.range);
                    self.deferred.segments.push(segment.clone());
                }
                self.deferred.sources.extend(intent.window.sources.clone());
                self.deferred.retain_sources();
            } else {
                intent.check_replay(window)?;
            }
        }
        intent.window.segments.truncate(intent.committed);
        intent.window.retain_sources();
        self.accept(intent.window);
        Ok(Some(plan))
    }
}

impl Intent {
    fn check_replay(&self, replay: &Window) -> Result<(), &'static str> {
        let skip = self
            .window
            .segments
            .len()
            .checked_sub(replay.segments.len())
            .filter(|n| *n <= self.committed)
            .ok_or("checkpoint_replay_required")?;
        for (index, new) in replay.segments.iter().enumerate() {
            let old = &self.window.segments[skip + index];
            if old.run_id != new.run_id
                || old.year_month != new.year_month
                || old.range != new.range
                || old.sources != new.sources
            {
                return Err("checkpoint_replay_required");
            }
            if old.auxiliary_sources == new.auxiliary_sources {
                continue;
            }
            // Only a durable segment can supply the diagnostic binding
            // of a header that has since expired.
            if skip + index >= self.committed
                || new
                    .auxiliary_sources
                    .iter()
                    .any(|(n, key)| old.auxiliary_sources.get(n) != Some(key))
                || old.auxiliary_sources.keys().any(|n| {
                    !new.auxiliary_sources.contains_key(n)
                        && !new
                            .gaps
                            .iter()
                            .any(|g| g.ordinal == *n && g.reason == "missing_t3_turn")
                })
            {
                return Err("checkpoint_replay_required");
            }
        }
        Ok(())
    }
}

impl Window {
    pub(super) fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    fn retain_sources(&mut self) {
        self.sources.retain(|key, _| {
            self.segments
                .iter()
                .any(|s| s.sources.contains(key) || s.auxiliary_sources.values().any(|k| k == key))
        });
    }

    // Only supplied launches retire a deferred write. A new window may
    // overlap the old one while still lacking all of its headers.
    pub(super) fn backfill(&mut self, new: &Segment) {
        if !self.segments.iter().any(|s| s.range.overlaps(new.range)) {
            return;
        }
        let mut first = new.range.first;
        for gap in &new.gaps {
            if gap.reason != "missing_t3_turn" {
                continue;
            }
            if first < gap.ordinal {
                self.remove_range(Bounds {
                    first,
                    last: gap.ordinal - 1,
                });
            }
            first = gap.ordinal + 1;
        }
        if first <= new.range.last {
            self.remove_range(Bounds {
                first,
                last: new.range.last,
            });
        }
    }

    // Archived launches can arrive in smaller batches. Keep the
    // outstanding pieces with their original identity and input bindings.
    fn remove_range(&mut self, covered: Bounds) {
        if !self.segments.iter().any(|s| s.range.overlaps(covered)) {
            return;
        }
        let mut rest = Vec::new();
        for s in self.segments.drain(..) {
            if !s.range.overlaps(covered) {
                rest.push(s);
                continue;
            }
            if s.range.first < covered.first {
                rest.push(s.slice(Bounds {
                    first: s.range.first,
                    last: covered.first - 1,
                }));
            }
            if s.range.last > covered.last {
                rest.push(s.slice(Bounds {
                    first: covered.last + 1,
                    last: s.range.last,
                }));
            }
        }
        self.segments = rest;
        self.retain_sources();
    }
}

impl Segment {
    fn slice(&self, range: Bounds) -> Self {
        let mut part = self.clone();
        part.range = range;
        let kept = range.first..=range.last;
        part.auxiliary_sources.retain(|n, _| kept.contains(n));
        part.gaps.retain(|g| kept.contains(&g.ordinal));
        part.reassigned.retain(|n| kept.contains(n));
        part
    }
}
