//! One atomic, self-checking journal per dataset. The existing ingest lock
//! serializes its updates, including with a competing end in another worktree.
use super::*;
use agent_run_tracker::fs_atomic::write_bytes_atomic;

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
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    window: Window,
    // Earlier segments have committed. The next may or may not have.
    committed: usize,
}

fn digest(book: &Book) -> String {
    bytes_digest(&serde_json::to_vec(book).expect("serializable book"))
}

pub(super) fn load(path: &Path, cli: &GlobalOpts) -> Result<Book, CliError> {
    let invalid = || error(cli, "checkpoint_unavailable");
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Book::default()),
        Err(_) => return Err(invalid()),
    };
    let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if envelope.schema_version != SCHEMA_VERSION || envelope.digest != digest(&envelope.book) {
        return Err(invalid());
    }
    Ok(envelope.book)
}

impl Book {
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
            });
            return Ok(self.entries.last_mut().unwrap());
        };
        let entry = &mut self.entries[i];
        if let Some(intent) = &entry.in_flight {
            // After a crash re-preview the whole batch. Content may have
            // grown, but the authorized ranges and owners cannot change.
            let shape = |s: &Segment| {
                (
                    s.run_id.clone(),
                    s.year_month.clone(),
                    s.range,
                    s.sources.clone(),
                    s.auxiliary_sources.clone(),
                )
            };
            if !intent
                .window
                .segments
                .iter()
                .map(shape)
                .eq(window.segments.iter().map(shape))
            {
                return Err(error(cli, "checkpoint_replay_required"));
            }
        }
        for s in &window.segments {
            for old in &entry.confirmed {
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
        Ok(entry)
    }
}

impl Entry {
    pub(super) fn verify_sources(
        &self,
        files: &[PathBuf],
        current: &Sources,
        cli: &GlobalOpts,
    ) -> Result<(), CliError> {
        // An interrupted batch may have seen a longer prefix than the
        // previous confirmation. Its bytes must survive re-preview too.
        let prior = self
            .in_flight
            .as_ref()
            .map_or(&self.sources, |i| &i.window.sources);
        verify(files, current, prior).map_err(|c| error(cli, c))
    }

    fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.confirmed
            .iter()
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
        holes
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
            "in_flight":self.in_flight,"sources":self.sources,
            "next":self.blocker().unwrap_or("verify_sources")})
    }

    fn accept(&mut self, window: Window) {
        self.sources.extend(window.sources);
        for mut new in window.segments {
            // A T3 gap is tied to a launch. A direct pending tool is tied
            // to its entire selection and needs a replay covering it.
            if self.scope.adapter == Adapter::T3 {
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
    pub(crate) fn begin(&self, index: usize, held: &str) -> Result<Pending<'_>, CliError> {
        let mut book = load(&self.path, self.cli)?;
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
            entry.verify_sources(&self.files, &self.window.sources, self.cli)?;
            entry.in_flight = Some(Intent {
                window: self.window.clone(),
                committed: 0,
            });
            book.save(&self.path, self.cli)?;
        } else if entry
            .in_flight
            .as_ref()
            .is_none_or(|i| i.committed != index || i.window != self.window)
        {
            return Err(error(self.cli, "checkpoint_replay_required"));
        }
        Ok(Pending { batch: self, book })
    }
}

impl Pending<'_> {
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
        entry.records.insert(owner.run_id.clone(), Stamp::of(&raw));
        intent.committed += 1;
        if intent.committed == intent.window.segments.len() {
            let complete = entry.in_flight.take().unwrap();
            entry.accept(complete.window);
        }
        self.book.save(&batch.path, batch.cli)
    }
}

#[test]
fn interruption_before_the_first_commit_requires_a_reviewed_replay() {
    let root = std::env::temp_dir().join(format!(
        "art-journal-{}-{}",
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
    drop(preview("original").unwrap().begin(0, "").unwrap());
    let interrupted = read();
    assert_eq!(interrupted.blocker, Some("checkpoint_replay_required"));
    assert_eq!(interrupted.summary["confirmed"], json!([]));
    assert_eq!(interrupted.summary["in_flight"]["committed"], 0);
    assert!(preview("replacement").is_err());
    assert_eq!(read().summary, interrupted.summary);
    let replay = preview("original and later").unwrap();
    let pending = replay.begin(0, "").unwrap();
    let path =
        agent_run_tracker::write::run_file_path(&root, &target.repo, &target.month, &target.id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "record\n").unwrap();
    pending.confirm(&path).unwrap();
    assert_eq!(read().blocker, None);
    fs::remove_dir_all(root).unwrap();
}
