//! One atomic, self-checking journal per dataset. The existing ingest lock
//! serializes its updates, including with a competing end in another worktree.
use super::*;
use agent_run_tracker::fs_atomic::write_bytes_atomic;
mod recovery;
pub(super) use recovery::Recovery;

pub(super) fn path(root: &Path, repo: &str) -> PathBuf {
    root.join(".art/checkpoints")
        .join(format!("{}.json", content_digest(repo)))
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Book {
    pub entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema_version: u32,
    digest: String,
    book: Book,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub scope: Scope,
    pub sources: Sources,
    // A later, valid but shorter Run must not inherit confirmed coverage.
    records: BTreeMap<String, Stamp>,
    confirmed: Vec<Segment>,
    in_flight: Option<Intent>,
    // Keep the original owners and source bindings of unwritten ranges
    // when a later, separately reviewed T3 window supersedes an intent.
    #[serde(default, skip_serializing_if = "Window::is_empty")]
    deferred: Window,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    window: Window,
    // Earlier segments have committed. The next may or may not have.
    committed: usize,
    // Written under the Run lock before its atomic append. Only the exact
    // predicted prefix proves a commit whose confirmation was interrupted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prepared: Option<Stamp>,
}

fn digest(book: &Book) -> String {
    bytes_digest(&serde_json::to_vec(book).expect("serializable book"))
}

// A second, much smaller file can exclude an unrelated Run when the
// journal is damaged. It never proves coverage. Install it before adding
// an owner, so an interrupted update can only overestimate membership.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Owners {
    schema_version: u32,
    runs: BTreeSet<String>,
    digest: String,
}

fn owner_path(path: &Path) -> PathBuf {
    path.parent()
        .unwrap()
        .with_file_name("checkpoint-owners")
        .join(path.file_name().unwrap())
}

fn owner_digest(path: &Path, runs: &BTreeSet<String>) -> String {
    bytes_digest(
        &serde_json::to_vec(&(SCHEMA_VERSION, path.file_name(), runs)).expect("owner keys"),
    )
}

pub(super) fn load_for_run(
    root: &Path,
    repo: &str,
    id: &str,
    cli: &GlobalOpts,
) -> Result<Book, CliError> {
    let path = path(root, repo);
    load(&path, cli).or_else(|err| {
        let known = fs::read(owner_path(&path))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Owners>(&bytes).ok());
        if known.is_some_and(|owners| {
            owners.schema_version == SCHEMA_VERSION
                && owners.digest == owner_digest(&path, &owners.runs)
                && !owners.runs.contains(&content_digest(id))
        }) {
            Ok(Book::default())
        } else {
            Err(err)
        }
    })
}

pub(super) fn load(path: &Path, cli: &GlobalOpts) -> Result<Book, CliError> {
    load_verified(path, cli).map(|(book, _)| book)
}

fn load_verified(path: &Path, cli: &GlobalOpts) -> Result<(Book, String), CliError> {
    let invalid = || error(cli, "checkpoint_unavailable");
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && matches!(owner_path(path).try_exists(), Ok(false)) =>
        {
            let book = Book::default();
            let checksum = digest(&book);
            return Ok((book, checksum));
        }
        Err(_) => return Err(invalid()),
    };
    let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if envelope.schema_version != SCHEMA_VERSION || envelope.digest != digest(&envelope.book) {
        return Err(invalid());
    }
    Ok((envelope.book, envelope.digest))
}

impl Book {
    fn save_owners(&self, path: &Path, cli: &GlobalOpts) -> Result<(), CliError> {
        // Establish the empty journal first. An index without a journal
        // means progress was lost, even after the very first interruption.
        if !path
            .try_exists()
            .map_err(|_| error(cli, "checkpoint_unavailable"))?
        {
            Self::default().save(path, cli)?;
        }
        let runs = self
            .entries
            .iter()
            .flat_map(Entry::segments)
            .map(|s| content_digest(&s.run_id))
            .collect();
        let owners = Owners {
            schema_version: SCHEMA_VERSION,
            digest: owner_digest(path, &runs),
            runs,
        };
        let bytes = serde_json::to_vec(&owners).expect("serializable owners");
        let index = owner_path(path);
        if fs::read(&index).ok().as_ref() != Some(&bytes) {
            write_bytes_atomic(&index, &bytes).map_err(|_| error(cli, "checkpoint_unavailable"))?;
        }
        Ok(())
    }

    fn save(&self, path: &Path, cli: &GlobalOpts) -> Result<(), CliError> {
        let bytes = serde_json::to_vec(&json!({
            "schema_version":SCHEMA_VERSION, "digest":digest(self), "book":self
        }))
        .expect("serializable checkpoint");
        write_bytes_atomic(path, &bytes).map_err(|_| error(cli, "checkpoint_unavailable"))
    }

    pub fn entry(
        &mut self,
        scope: &Scope,
        window: &Window,
        cli: &GlobalOpts,
    ) -> Result<&mut Entry, CliError> {
        let mut matched = None;
        for (index, entry) in self.entries.iter().enumerate() {
            let same_run = window.segments.iter().any(|s| entry.has(&s.run_id));
            let same_thread = scope.adapter == Adapter::T3 && entry.scope == *scope;
            if !same_run && !same_thread {
                continue;
            }
            if entry.scope != *scope || matched.replace(index).is_some() {
                return Err(error(cli, "checkpoint_scope_changed"));
            }
        }
        let Some(i) = matched else {
            self.entries.push(Entry {
                scope: scope.clone(),
                sources: Sources::new(),
                records: BTreeMap::new(),
                confirmed: Vec::new(),
                in_flight: None,
                deferred: Window::default(),
            });
            return Ok(self.entries.last_mut().unwrap());
        };
        Ok(&mut self.entries[i])
    }
}

impl Entry {
    fn check_owners(&self, window: &Window, cli: &GlobalOpts) -> Result<(), CliError> {
        for s in &window.segments {
            // A deferred launch has no confirmed binding to inherit.
            // Require the original inputs when actually backfilling it.
            if self.deferred.segments.iter().any(|old| {
                old.run_id == s.run_id
                    && old.range.overlaps(s.range)
                    && ((!old.sources.is_empty() && s.sources != old.sources)
                        || old.auxiliary_sources.iter().any(|(n, key)| {
                            (s.range.first..=s.range.last).contains(n)
                                && s.auxiliary_sources.get(n) != Some(key)
                        }))
            }) {
                return Err(error(cli, "checkpoint_scope_changed"));
            }
            for old in self.confirmed.iter().chain(&self.deferred.segments) {
                if s.run_id == old.run_id {
                    if s.year_month != old.year_month
                        || (!old.sources.is_empty()
                            && !s.sources.is_empty()
                            && s.sources != old.sources)
                        || s.auxiliary_sources.iter().any(|(ordinal, source)| {
                            old.auxiliary_sources
                                .get(ordinal)
                                .is_some_and(|bound| bound != source)
                        })
                    {
                        return Err(error(cli, "checkpoint_scope_changed"));
                    }
                } else if s.range.overlaps(old.range)
                    && (old.range.first.max(s.range.first)..=old.range.last.min(s.range.last)).any(
                        |n| {
                            !old.reassigned.contains(&n)
                                && !old
                                    .gaps
                                    .iter()
                                    .any(|gap| gap.ordinal == n && gap.reason == "missing_t3_turn")
                        },
                    )
                {
                    return Err(error(cli, "checkpoint_scope_changed"));
                }
            }
        }
        Ok(())
    }

    fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.confirmed
            .iter()
            .chain(&self.deferred.segments)
            .chain(self.in_flight.iter().flat_map(|i| i.window.segments.iter()))
    }

    pub fn has(&self, id: &str) -> bool {
        self.segments().any(|s| s.run_id == id)
    }

    // An ended owner may refresh an existing interval, including the
    // unconfirmed segment of an interrupted transaction. Never give it
    // a new launch or take back a placeholder resolved on a different Run.
    pub(super) fn can_replay(&self, id: &str, month: &str, range: Bounds) -> bool {
        self.scope.adapter == Adapter::T3
            && self.segments().any(|s| {
                s.run_id == id
                    && s.year_month == month
                    && s.range.contains(range)
                    && s.reassigned
                        .range(range.first..=range.last)
                        .next()
                        .is_none()
            })
    }

    fn verify_record(&self, id: &str, raw: &str) -> Result<(), &'static str> {
        let Some(stamp) = self.records.get(id) else {
            return Ok(());
        };
        if !stamp.matches_prefix(raw.as_bytes()) {
            return Err("checkpoint_run_changed");
        }
        // Other owners can finish or link a commit between batches. A new
        // task on any owner changes the scope of the whole collection.
        let tail = raw.get(stamp.len..).ok_or("checkpoint_run_changed")?;
        for line in tail.lines().filter(|line| !line.trim().is_empty()) {
            let event: crate::EventEnvelope =
                serde_json::from_str(line).map_err(|_| "checkpoint_run_changed")?;
            if let crate::EventPayload::TaskLinked { task_id } = event.payload
                && !self.scope.task_ids.contains(&task_id)
            {
                return Err("checkpoint_scope_changed");
            }
        }
        Ok(())
    }

    pub(super) fn verify_runs(&self, root: &Path, repo: &str) -> Result<(), &'static str> {
        let mut checked = BTreeSet::new();
        for owner in self.segments() {
            let id = &owner.run_id;
            if !self.records.contains_key(id) || !checked.insert(id) {
                continue;
            }
            let path = crate::resolve_run_file(root, repo, &owner.year_month, id)
                .map_err(|_| "checkpoint_run_changed")?;
            let raw = fs::read_to_string(path).map_err(|_| "checkpoint_run_changed")?;
            self.verify_record(id, &raw)?;
        }
        Ok(())
    }

    fn missing(&self) -> Vec<Bounds> {
        let mut ranges: Vec<_> = self.confirmed.iter().map(|s| s.range).collect();
        ranges.sort_unstable_by_key(|r| r.first);
        let mut next = self.scope.bounds.first;
        let mut holes = Vec::new();
        for r in ranges {
            if r.first > next {
                holes.push(Bounds {
                    first: next,
                    last: r.first - 1,
                });
            }
            next = next.max(r.last + 1);
        }
        if next <= self.scope.bounds.last {
            holes.push(Bounds {
                first: next,
                last: self.scope.bounds.last,
            });
        }
        if self.deferred.is_empty() {
            return holes;
        }
        // An unwritten refresh of a previously covered launch also needs
        // attention. Do not let its earlier coverage hide that obligation.
        holes.extend(self.deferred.segments.iter().map(|s| s.range));
        holes.sort_unstable_by_key(|r| r.first);
        let mut merged: Vec<Bounds> = Vec::new();
        for hole in holes {
            if let Some(last) = merged.last_mut()
                && hole.first <= last.last + 1
            {
                last.last = last.last.max(hole.last);
            } else {
                merged.push(hole);
            }
        }
        merged
    }

    pub fn blocker(&self) -> Option<&'static str> {
        if self.in_flight.is_some() {
            Some("checkpoint_replay_required")
        } else if !self.missing().is_empty() {
            Some("checkpoint_range_missing")
        } else if self.confirmed.iter().any(|s| !s.gaps.is_empty()) || self.sources.is_empty() {
            Some("checkpoint_pending")
        } else {
            None
        }
    }

    pub fn summary(&self) -> Value {
        json!({"scope":self.scope,"confirmed":self.confirmed,"unconfirmed":self.missing(),
            "deferred":self.deferred.segments,
            "in_flight":self.in_flight,"sources":self.sources,
            "next":self.blocker().unwrap_or("verify_sources")})
    }

    fn accept(&mut self, window: Window) {
        self.sources.extend(window.sources);
        for mut new in window.segments {
            self.deferred.backfill(&new);
            // A T3 gap is tied to a launch. A direct pending tool is tied
            // to its entire selection and needs a replay covering it.
            if self.scope.adapter == Adapter::T3 {
                // A missing header says nothing about an earlier reading
                // on this owner. Preserve its last gap, including a pending
                // tool, or keep the verified turn closed. An absent launch
                // on a different Run never inherits this evidence.
                new.gaps.retain_mut(|gap| {
                    if gap.reason != "missing_t3_turn" {
                        return true;
                    }
                    let Some(previous) = self.confirmed.iter().rev().find(|s| {
                        s.run_id == new.run_id
                            && (s.range.first..=s.range.last).contains(&gap.ordinal)
                            && !s.reassigned.contains(&gap.ordinal)
                    }) else {
                        return true;
                    };
                    if let Some(prior) = previous.gaps.iter().find(|g| g.ordinal == gap.ordinal) {
                        gap.clone_from(prior);
                        true
                    } else {
                        false
                    }
                });
                for old in &mut self.confirmed {
                    // Preserve the bindings of any segment this replay
                    // replaces, even if it omits a previously selected log.
                    if old.run_id == new.run_id && new.range.contains(old.range) {
                        new.sources.append(&mut old.sources);
                        new.auxiliary_sources.append(&mut old.auxiliary_sources);
                    }
                    if old.run_id != new.run_id && old.range.overlaps(new.range) {
                        old.reassigned.extend(
                            old.range.first.max(new.range.first)
                                ..=old.range.last.min(new.range.last),
                        );
                    }
                    old.gaps
                        .retain(|gap| !(new.range.first..=new.range.last).contains(&gap.ordinal));
                }
            }
            self.confirmed
                .retain(|s| !new.range.contains(s.range) || s.run_id != new.run_id);
            self.confirmed.push(new);
        }
    }
}

pub(crate) struct Pending<'a> {
    batch: &'a Batch<'a>,
    book: Book,
}

impl Batch<'_> {
    /// Called after locked validation and staging, before the JSONL commit.
    pub(crate) fn begin(
        &self,
        index: usize,
        held: &str,
        expected: Stamp,
    ) -> Result<Pending<'_>, CliError> {
        let (mut book, original) = load_verified(&self.path, self.cli)?;
        let entry = book.entry(&self.scope, &self.window, self.cli)?;
        let segment = self
            .window
            .segments
            .get(index)
            .ok_or_else(|| error(self.cli, "checkpoint_replay_required"))?;
        if crate::run_has_ended(held)
            && !entry.can_replay(&segment.run_id, &segment.year_month, segment.range)
        {
            return Err(unsupported(self.cli));
        }
        entry
            .verify_record(&segment.run_id, held)
            .map_err(|code| error(self.cli, code))?;
        if index == 0 {
            if self.recovery
                != entry.prepare(&self.root, &self.repo, &self.files, &self.window, self.cli)?
            {
                return Err(crate::direct::stale(self.cli));
            }
            entry.in_flight = Some(Intent {
                window: self.window.clone(),
                committed: 0,
                prepared: None,
            });
        }
        let intent = entry
            .in_flight
            .as_mut()
            .filter(|i| i.committed == index && i.window == self.window)
            .ok_or_else(|| error(self.cli, "checkpoint_replay_required"))?;
        intent.prepared = Some(expected);
        let persist = || {
            if index == 0 {
                book.save_owners(&self.path, self.cli)?;
            }
            book.save(&self.path, self.cli)
        };
        persist().map_err(|err| self.intent_failure(err, &original, &book))?;
        Ok(Pending { batch: self, book })
    }

    fn intent_failure(&self, err: CliError, original: &str, proposed: &Book) -> CliError {
        // An empty journal and the conservative owner index alone never
        // establish an intent. Only a validated journal can prove the write.
        let (intent, outcome) = match load_verified(&self.path, self.cli) {
            Ok((_, hash)) if hash == original => ("failed", "failed"),
            Ok((_, hash)) if hash == digest(proposed) => ("completed", "partial"),
            _ => ("unknown", "unknown"),
        };
        err.details(json!({
            "outcome":outcome,
            "steps":{"intent":intent,"records":"not_started","checkpoint":"not_started"}
        }))
    }
}

impl Pending<'_> {
    /// The intent is durable. Do not infer the number of appended events
    /// from a failed filesystem call, or include the Run path in a receipt.
    pub(crate) fn records_failed(&self, unchanged: bool) -> CliError {
        CliError::Runtime(self.batch.cli.error_text(
            "checkpoint-records-failed",
            "检查点已保存写入意图，Run 写入未确认。请核对文件权限，查看 art run checkpoints 后重新预览原绑定批次。",
        ))
        .details(json!({
            "outcome":"partial",
            "steps":{"intent":"completed","records":if unchanged {"failed"} else {"unknown"},
                     "checkpoint":"not_started"}
        }))
    }

    /// Called while Committed still owns the lock. On failure the intent
    /// survives and the next process must replay through normal deduplication.
    pub(crate) fn confirm(mut self, path: &Path) -> Result<(), CliError> {
        let batch = self.batch;
        let entry = self.book.entry(&batch.scope, &batch.window, batch.cli)?;
        let intent = entry
            .in_flight
            .as_mut()
            .ok_or_else(|| error(batch.cli, "checkpoint_unavailable"))?;
        let owner = intent
            .window
            .segments
            .get(intent.committed)
            .ok_or_else(|| error(batch.cli, "checkpoint_unavailable"))?;
        let raw = fs::read(path).map_err(|_| error(batch.cli, "checkpoint_run_changed"))?;
        let expected = intent
            .prepared
            .take()
            .ok_or_else(|| error(batch.cli, "checkpoint_unavailable"))?;
        if !expected.matches_prefix(&raw) {
            return Err(error(batch.cli, "checkpoint_run_changed"));
        }
        entry.records.insert(owner.run_id.clone(), expected);
        intent.committed += 1;
        if intent.committed == intent.window.segments.len() {
            let complete = entry.in_flight.take().unwrap();
            entry.accept(complete.window);
        }
        self.book.save(&batch.path, batch.cli)
    }
}

#[cfg(test)]
fn fixture(label: &str) -> (RunTarget, GlobalOpts) {
    let root = std::env::temp_dir().join(format!(
        "art-journal-{label}-{}-{}",
        std::process::id(),
        crate::now_ms()
    ));
    fs::create_dir(&root).unwrap();
    let target = RunTarget {
        root: root.clone(),
        repo: "demo".into(),
        month: "2026-12".into(),
        id: "run_01hq0fzb2g0000000000000000".into(),
        active: None,
    };
    let cli = GlobalOpts {
        lang: crate::Lang::En,
        json: true,
        quiet: false,
        repo: Some(target.repo.clone()),
        data_repo: Some(root.clone()),
    };
    (target, cli)
}

#[test]
fn changed_run_and_unreadable_intent_do_not_claim_zero_writes() {
    let (target, cli) = fixture("uncertain-append");
    let root = &target.root;
    let path =
        agent_run_tracker::write::run_file_path(root, &target.repo, &target.month, &target.id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        root.join("data/v1/datasets.json"),
        r#"{"schema_version":1,"datasets":{"demo":{"work_items":"gh:example/demo"}}}"#,
    )
    .unwrap();
    fs::write(&path, "\n").unwrap();
    let bounds = Bounds { first: 1, last: 1 };
    let batch = Batch::review(
        &cli,
        &target,
        Scope {
            adapter: Adapter::T3,
            bounds,
            source_id: content_digest("thread"),
            task_ids: BTreeSet::from(["gh:example/demo#1".into()]),
        },
        Window {
            segments: vec![Segment::new(&target, bounds, BTreeSet::new(), vec![])],
            ..Window::default()
        },
        vec![],
        &mut String::new(),
    )
    .unwrap();
    let repo = crate::DataRepo::new(root);
    let err = RunTarget::commit_with(
        target.begin(&repo).unwrap(),
        Some((&batch, 0)),
        |_| Ok(std::borrow::Cow::Borrowed(&[])),
        // A writer outside ART changes the Run after staging, even on
        // a duplicate-only replay. Neither the original nor a count is safe.
        || {
            fs::write(&path, "foreign").unwrap();
            Ok(())
        },
        || panic!("must not confirm a changed Run"),
    )
    .unwrap_err();
    let CliError::Detailed(_, fields) = err.target_failure(1, 3, 7, 2) else {
        panic!()
    };
    assert_eq!(fields["outcome"], "partial");
    assert_eq!(fields["steps"]["records"], "unknown");
    assert_eq!(fields["steps"]["targets"]["completed"], 1);
    assert!(fields.get("events_written").is_none());
    assert!(fields.get("events_skipped_duplicate").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), "foreign");

    let proposed = load(&batch.path, &cli).unwrap();
    let inspect = || {
        let err = error(&cli, "checkpoint_unavailable");
        let CliError::Detailed(_, fields) =
            batch.intent_failure(err, &digest(&Book::default()), &proposed)
        else {
            panic!()
        };
        fields
    };
    assert_eq!(inspect()["outcome"], "partial");
    assert_eq!(inspect()["steps"]["intent"], "completed");
    fs::write(&batch.path, "{").unwrap();
    let unreadable = inspect();
    assert_eq!(unreadable["outcome"], "unknown");
    assert_eq!(unreadable["steps"]["intent"], "unknown");
    assert_eq!(unreadable["steps"]["records"], "not_started");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deferred_bindings_survive_a_partial_backfill() {
    let (owner, _) = fixture("deferred-backfill");
    let mut original = Segment::new(
        &owner,
        Bounds { first: 6, last: 10 },
        BTreeSet::new(),
        vec![],
    );
    original.auxiliary_sources = BTreeMap::from([
        (6, "left".into()),
        (8, "middle".into()),
        (10, "right".into()),
    ]);
    let mut pending = Window {
        sources: original
            .auxiliary_sources
            .values()
            .map(|key| (key.clone(), Stamp::of(key.as_bytes())))
            .collect(),
        segments: vec![original.clone()],
    };
    original.range = Bounds { first: 7, last: 9 };
    original.gaps.push(Gap {
        ordinal: 7,
        reason: "missing_t3_turn".into(),
        pending_tools: 0,
    });
    pending.backfill(&original);
    assert_eq!(pending.segments.len(), 2);
    assert_eq!(pending.segments[0].range, Bounds { first: 6, last: 7 });
    assert_eq!(
        pending.segments[1].range,
        Bounds {
            first: 10,
            last: 10
        }
    );
    assert_eq!(
        pending.segments[0].auxiliary_sources,
        BTreeMap::from([(6, "left".into())])
    );
    assert_eq!(
        pending.segments[1].auxiliary_sources,
        BTreeMap::from([(10, "right".into())])
    );
    assert_eq!(pending.sources.len(), 2);
    assert!(!pending.sources.contains_key("middle"));
    fs::remove_dir_all(owner.root).unwrap();
}

#[test]
fn a_new_t3_window_can_follow_an_expired_prepared_batch() {
    let (owner, cli) = fixture("expired-batch");
    let root = &owner.root;
    let path = agent_run_tracker::write::run_file_path(root, &owner.repo, &owner.month, &owner.id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let scope = Scope {
        adapter: Adapter::T3,
        source_id: content_digest("thread"),
        task_ids: BTreeSet::from(["gh:example/demo#1".to_owned()]),
        bounds: Bounds { first: 1, last: 60 },
    };
    let file = root.join("source");
    fs::write(&file, "original").unwrap();
    let preview = |range, gaps, file: &Path, key: &mut String| {
        let raw = fs::read_to_string(file).unwrap();
        let mut sources = Sources::new();
        let key_id = observe(&mut sources, file, &raw, &cli).unwrap();
        let segment = Segment::new(&owner, range, BTreeSet::from([key_id]), gaps);
        Batch::review(
            &cli,
            &owner,
            scope.clone(),
            Window {
                segments: vec![segment],
                sources,
            },
            vec![file.to_owned()],
            key,
        )
    };
    let pending = Gap {
        ordinal: 4,
        reason: "pending_tool_result".into(),
        pending_tools: 1,
    };
    let before = Bounds { first: 1, last: 10 };
    let later = Bounds {
        first: 11,
        last: 60,
    };
    let first = preview(before, vec![pending.clone()], &file, &mut String::new()).unwrap();
    drop(first.begin(0, "", Stamp::of(b"first\n")).unwrap());
    fs::write(&path, "first\n").unwrap();
    let saved = fs::read(&first.path).unwrap();
    let replacement = root.join("replacement");
    fs::write(&replacement, "original").unwrap();
    assert!(preview(later, vec![], &replacement, &mut String::new()).is_err());
    fs::write(&file, "original plus tail").unwrap();
    let mut key = String::new();
    let batch = preview(later, vec![], &file, &mut key).unwrap();
    assert_eq!(fs::read(&first.path).unwrap(), saved);
    // If the Run changes after preview, even the choice of which segments
    // can be recovered must be reviewed again under the ingest lock.
    fs::write(&path, "").unwrap();
    let mut changed = String::new();
    let unverified = preview(later, vec![], &file, &mut changed).unwrap();
    assert_eq!(
        unverified.recovery_summary().unwrap(),
        json!({"verified":[], "deferred":[before]})
    );
    assert_eq!(
        batch.recovery_summary().unwrap(),
        json!({"verified":[before],"deferred":[]})
    );
    assert_ne!(key, changed);
    assert!(batch.begin(0, "", Stamp::of(b"later\n")).is_err());
    assert_eq!(fs::read(&first.path).unwrap(), saved);
    fs::write(&path, "first\n").unwrap();
    let write = batch
        .begin(0, "first\n", Stamp::of(b"first\nlater\n"))
        .unwrap();
    fs::write(&path, "first\nlater\n").unwrap();
    write.confirm(&path).unwrap();
    let book = load(&batch.path, &cli).unwrap();
    let entry = &book.entries[0];
    assert!(entry.in_flight.is_none());
    assert!(entry.missing().is_empty());
    assert_eq!(entry.confirmed[0].range, before);
    assert_eq!(entry.confirmed[0].gaps, [pending]);
    assert_eq!(entry.blocker(), Some("checkpoint_pending"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_a_durable_prepared_segment_survives_expired_headers() {
    for durable in [false, true] {
        let (owner, cli) = fixture(if durable { "written" } else { "unwritten" });
        let root = &owner.root;
        let path =
            agent_run_tracker::write::run_file_path(root, &owner.repo, &owner.month, &owner.id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let scope = Scope {
            adapter: Adapter::T3,
            source_id: content_digest("thread"),
            task_ids: BTreeSet::from(["gh:example/demo#1".to_owned()]),
            bounds: Bounds { first: 1, last: 4 },
        };
        let file = root.join("source");
        fs::write(&file, "source").unwrap();
        let mut sources = Sources::new();
        let primary = observe(&mut sources, &file, "source", &cli).unwrap();
        let pending = Gap {
            ordinal: 2,
            reason: "pending_tool_result".into(),
            pending_tools: 1,
        };
        let mut first = Segment::new(
            &owner,
            Bounds { first: 1, last: 3 },
            BTreeSet::from([primary]),
            vec![pending.clone()],
        );
        let mut last = first.clone();
        last.run_id = "run_01hq0fzb2g0000000000000001".into();
        last.range = Bounds { first: 4, last: 4 };
        last.gaps.clear();
        let diagnostic = root.join("diagnostic");
        fs::write(&diagnostic, "log").unwrap();
        let mut original = sources.clone();
        let key = observe(&mut original, &diagnostic, "log", &cli).unwrap();
        first.auxiliary_sources.insert(1, key.clone());
        let preview = |segments: Vec<Segment>| {
            let with_log = !segments[0].auxiliary_sources.is_empty();
            let mut files = vec![file.clone()];
            if with_log {
                files.push(diagnostic.clone());
            }
            Batch::review(
                &cli,
                &owner,
                scope.clone(),
                Window {
                    segments,
                    sources: if with_log {
                        original.clone()
                    } else {
                        sources.clone()
                    },
                },
                files,
                &mut String::new(),
            )
        };
        let batch = preview(vec![first.clone(), last.clone()]).unwrap();
        drop(batch.begin(0, "", Stamp::of(b"turns\n")).unwrap());
        let held = if durable { "turns\n" } else { "" };
        fs::write(&path, held).unwrap();
        let before = fs::read(&batch.path).unwrap();
        assert_eq!(preview(vec![last.clone()]).is_ok(), durable);
        assert_eq!(fs::read(&batch.path).unwrap(), before);
        first.gaps = (1..=2)
            .map(|ordinal| Gap {
                ordinal,
                reason: "missing_t3_turn".into(),
                pending_tools: 0,
            })
            .collect();
        first.auxiliary_sources.clear();
        assert_eq!(preview(vec![first.clone(), last.clone()]).is_ok(), durable);
        first.auxiliary_sources.insert(1, content_digest("changed"));
        assert!(preview(vec![first.clone(), last.clone()]).is_err());
        if durable {
            first.auxiliary_sources.clear();
        } else {
            first.auxiliary_sources.insert(1, key.clone());
        }
        let replay = preview(vec![first.clone(), last.clone()]).unwrap();
        let updated = format!("{held}replay\n");
        let write = replay
            .begin(0, held, Stamp::of(updated.as_bytes()))
            .unwrap();
        fs::write(&path, updated).unwrap();
        write.confirm(&path).unwrap();
        let second = path.with_file_name(format!("{}.jsonl", last.run_id));
        let write = replay.begin(1, "", Stamp::of(b"last\n")).unwrap();
        fs::write(&second, "last\n").unwrap();
        write.confirm(&second).unwrap();
        let book = load(&batch.path, &cli).unwrap();
        let entry = &book.entries[0];
        assert_eq!(entry.confirmed[0].auxiliary_sources[&1], key);
        assert!(entry.sources.contains_key(&key));
        assert_eq!(
            entry.confirmed[0].gaps,
            if durable { vec![pending] } else { first.gaps }
        );
        assert_eq!(entry.blocker(), Some("checkpoint_pending"));
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn interruption_before_the_first_commit_requires_a_reviewed_replay() {
    let (target, cli) = fixture("desktop");
    let root = target.root.clone();
    let file = root.join("source");
    let bounds = Bounds { first: 1, last: 5 };
    let preview = |raw: &str| {
        fs::write(&file, raw).unwrap();
        let scope = Scope {
            adapter: Adapter::CodexDesktop,
            bounds,
            source_id: content_digest("session"),
            task_ids: BTreeSet::from(["gh:example/demo#1".to_owned()]),
        };
        let mut sources = Sources::new();
        let primary = observe(&mut sources, &file, raw, &cli).unwrap();
        let segments = vec![Segment::new(
            &target,
            bounds,
            BTreeSet::from([primary]),
            vec![],
        )];
        Batch::review(
            &cli,
            &target,
            scope,
            Window { segments, sources },
            vec![file.clone()],
            &mut String::new(),
        )
    };
    let read = || {
        super::check(
            &root,
            &target.repo,
            &target.id,
            std::slice::from_ref(&file),
            &cli,
        )
        .unwrap()
        .unwrap()
    };
    // Drop the prepared transaction without committing any Run evidence.
    drop(
        preview("original")
            .unwrap()
            .begin(0, "", Stamp::of(b"record\n"))
            .unwrap(),
    );
    let interrupted = read();
    assert_eq!(interrupted.blocker, Some("checkpoint_replay_required"));
    assert_eq!(interrupted.summary["confirmed"], json!([]));
    assert_eq!(interrupted.summary["in_flight"]["committed"], 0);
    assert!(preview("replacement").is_err());
    assert_eq!(read().summary, interrupted.summary);
    let replay = preview("original and later").unwrap();
    let pending = replay.begin(0, "", Stamp::of(b"record\n")).unwrap();
    let path =
        agent_run_tracker::write::run_file_path(&root, &target.repo, &target.month, &target.id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "record\n").unwrap();
    pending.confirm(&path).unwrap();
    assert_eq!(read().blocker, None);
    fs::remove_dir_all(root).unwrap();
}
