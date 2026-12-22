//! Private, rebuildable watcher state for one Copilot OTel file.
//!
//! The state is a performance and recovery aid, never the accounting ledger.
//! Public facts and claims in the JSONL remain the only source of truth.

use std::collections::BTreeMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The private state of one watched source file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchState {
    /// Fingerprint of the current file generation, `None` for an empty file.
    pub generation: Option<String>,
    /// Bytes of this generation that are committed and not before pending evidence.
    pub committed_offset: u64,
    /// Unfinished evidence per source session, oldest generation first.
    ///
    /// The state file is shared by every session of one file, so the
    /// watermark is keyed by session: one session's hook must not clear
    /// another session's recovery evidence. A session keeps every
    /// generation that still holds unfinished evidence, because one long
    /// invocation can span several rotations before its root is exported.
    /// Each entry names the generation and the physical byte offset inside
    /// that generation, never an offset of a concatenated text.
    #[serde(default)]
    pub pending: BTreeMap<String, Vec<PendingEvidence>>,
    /// Authorized source session anchor to Run, established before its facts.
    pub bindings: BTreeMap<String, String>,
    /// How far the last round of each source session read, and in which file.
    ///
    /// Lines can be added to that file before it is replaced. A state of an
    /// earlier version does not have this.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub read: BTreeMap<String, ReadTo>,
    /// The generations that rounds found replaced, oldest first, at most
    /// [`MAX_REPLACED`]. A session looks through those that were current after
    /// its last round.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<Replaced>,
    /// What the last round of each source session found of the files that were
    /// replaced.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub archives: BTreeMap<String, Vec<Seen>>,
}

/// A generation that is no longer the current one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replaced {
    pub generation: String,
    /// When a round first found another generation in place of this one.
    pub replaced_ms: i64,
    /// The length of its file in the last round that read it.
    pub bytes: u64,
}

/// How many replaced generations the state lists.
///
/// The first round of a session reads all of them, and nobody can tell which
/// sessions are still to come.
pub const MAX_REPLACED: usize = 8;

/// The place where a round stopped reading.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadTo {
    /// Fingerprint of the generation that the round read.
    pub generation: String,
    /// The length of its file then, without what has to be corrected. See
    /// [`sound_part`].
    pub bytes: u64,
}

/// The length of a file and when it was last changed, in nanoseconds.
pub type Copy = (u64, i64);

/// What the last round of a session found of a generation that was replaced.
///
/// A process keeps the file it opened, so it goes on writing to a file that was
/// renamed. A session looks at the file again when it has changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub generation: String,
    /// How many bytes the session has read, up to the end of the last whole
    /// line, or `None` if it has not read the file since it was replaced. What
    /// has to be corrected does not count. See [`sound_part`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<u64>,
    /// The files that started like this generation, sorted, also if none of them
    /// could be used. Half a line at the end counts for their length.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<Copy>,
    /// The files that a round of another session found since then, when all files
    /// that this session needs had nothing for it. They do not start a round of
    /// this session again, but its next round still reads them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub searched: Option<Vec<Copy>>,
}

/// A replaced generation that no round of a session needed anything of, but that
/// can have grown after the last one, or that none has read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unread {
    /// The entry of the whole file, for the case that it cannot be read now.
    pub entry: PendingEvidence,
    /// How many bytes of it the session has read.
    pub read: u64,
    /// Whether the session has read the file since it was replaced. It then only
    /// needs the file if that is longer than [`read`](Self::read) now, and does
    /// not wait for one that is gone.
    pub again: bool,
    /// The files that the last round of the session found of it.
    pub copies: Vec<Copy>,
    /// The files that a round of another session has found since then.
    pub searched: Option<Vec<Copy>>,
}

impl Unread {
    /// Whether the files of the generation, `now`, are there and others than the
    /// last round of the session found.
    pub fn has_changed(&self, now: &[Copy]) -> bool {
        !now.is_empty() && self.copies != now
    }

    /// Whether the files of the generation, `now`, can have lines that the
    /// session has not read.
    pub fn has_grown(&self, now: &[Copy]) -> bool {
        self.has_changed(now) && now.iter().any(|(bytes, _)| *bytes > self.read)
    }

    /// The files that the last round of any session found of the generation, when
    /// it looked for what this session needs.
    pub fn last_found(&self) -> &[Copy] {
        self.searched.as_ref().unwrap_or(&self.copies)
    }
}

/// Unfinished evidence of one session in one file generation.
///
/// An entry that an earlier version wrote has only the first two fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEvidence {
    /// Fingerprint of the generation that holds the evidence.
    pub generation: String,
    /// Physical byte offset inside that generation's file.
    pub offset: u64,
    /// When a round first found another generation in place of this one.
    ///
    /// The spans of this one that other files verify had started by then, and so
    /// had the spans that verify them. Lines that are written later come from a
    /// process that still has this file open, and it writes all of its spans
    /// here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_ms: Option<i64>,
    /// Why the entry is kept, as of the last round that read the generation.
    #[serde(default, skip_serializing_if = "Reason::is_pending")]
    pub reason: Reason,
    /// The least length of the archive: that of the file in the last round of
    /// any session before it was replaced, or 0 if that is not known. What has
    /// to be corrected does not count. See [`sound_part`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bytes: u64,
}

fn is_zero(bytes: &u64) -> bool {
    *bytes == 0
}

/// Why a session keeps a generation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// It holds a pending unit, or a span that verifies one.
    #[default]
    Pending,
    /// It holds a span that may verify a pending unit of an archive, which
    /// nobody can tell while an archive cannot be read.
    MayVerify,
    /// No round found such a span in it. It can still hold one: it can have
    /// grown after its last round, or it follows an archive that did.
    Unproven,
}

/// How many archives that cannot be read, and in which no round found a needed
/// span, a session waits for.
///
/// Without a limit, a lost archive would leave an entry for every later file
/// that is lost as well.
pub const MAX_UNPROVEN: usize = 8;

impl Reason {
    fn is_pending(&self) -> bool {
        *self == Self::Pending
    }
}

impl PendingEvidence {
    /// Whether this evidence lives in `generation`.
    pub fn is_in(&self, generation: &str) -> bool {
        self.generation == generation
    }
}

impl WatchState {
    /// Make `generation` the current one, as a round finds it at `now_ms`.
    ///
    /// The times of the entries follow the order of the generations, also when
    /// the clock was set back in between.
    pub fn enter(&mut self, generation: Option<String>, now_ms: i64) {
        // The first successful round records the generation it saw, so the
        // next round can detect a rotation.
        if self.generation.is_some() && self.generation != generation {
            // A rotation keeps every session's pending evidence: each entry
            // names the generation that holds it, so an older generation is
            // still re-read instead of being dropped with the old cursor.
            self.committed_offset = 0;
        }
        let current = generation.as_deref().unwrap_or_default();
        let times = self.pending.values().flatten();
        let now_ms = times
            .filter_map(|entry| entry.replaced_ms)
            .chain(self.replaced.iter().map(|file| file.replaced_ms))
            .fold(now_ms, i64::max);
        let last = self.generation.take();
        let is_last = |generation: &str| last.as_deref() == Some(generation);
        let bytes = self
            .read
            .values()
            .filter(|read| is_last(&read.generation))
            .map(|read| read.bytes)
            .max()
            .unwrap_or(0);
        for entry in self.pending.values_mut().flatten() {
            if entry.is_in(current) {
                entry.replaced_ms = None;
            } else if entry.replaced_ms.is_none() {
                entry.replaced_ms = Some(now_ms);
                entry.bytes = if is_last(&entry.generation) { bytes } else { 0 };
                // What was added after the last round can need a line that was
                // done before it, such as the root of a late subagent.
                entry.offset = 0;
            }
        }
        if let Some(last) = last {
            self.replaced.retain(|file| file.generation != last);
            self.replaced.push(Replaced {
                generation: last,
                replaced_ms: now_ms,
                bytes,
            });
        }
        self.replaced.retain(|file| file.generation != current);
        let surplus = self.replaced.len().saturating_sub(MAX_REPLACED);
        self.replaced.drain(..surplus);
        // A file that is back in place is read as the current one, and the older
        // ones are not looked at any more, unless the session waits for them.
        let (replaced, read, pending) = (&self.replaced, &self.read, &self.pending);
        self.archives.retain(|session, files| {
            let held = pending.get(session).map_or(&[][..], Vec::as_slice);
            files.retain(|file| {
                let is_last = |read: &ReadTo| read.generation == file.generation;
                file.generation != current
                    && (replaced.iter().any(|it| it.generation == file.generation)
                        || held.iter().any(|entry| entry.is_in(&file.generation))
                        || read.get(session).is_some_and(is_last))
            });
            !files.is_empty()
        });
        self.generation = generation;
    }

    /// Whether any round has read the watched file before.
    pub fn is_known(&self) -> bool {
        *self != Self::default()
    }

    fn seen(&self, session: &str, generation: &str) -> Option<&Seen> {
        let mut files = self.archives.get(session)?.iter();
        files.find(|file| file.generation == generation)
    }

    /// How far `session` has read `generation` since that was replaced, or
    /// `None` if it has not.
    pub fn archive_read(&self, session: &str, generation: &str) -> Option<u64> {
        self.seen(session, generation)?.read
    }

    /// Record how far `session` has read `generation`, which was replaced.
    pub fn read_archive(&mut self, session: &str, generation: &str, read: Option<u64>) {
        self.seen_mut(session, generation).read = read;
    }

    /// Record which files a round of `session` found of `generation`, which was
    /// replaced.
    pub fn found_archive(&mut self, session: &str, generation: &str, copies: Vec<Copy>) {
        let seen = self.seen_mut(session, generation);
        (seen.copies, seen.searched) = (copies, None);
    }

    /// Record which files of `generation` a round of another session found, when
    /// all files that `session` needs had nothing for it.
    pub fn searched_archive(&mut self, session: &str, generation: &str, copies: Vec<Copy>) {
        self.seen_mut(session, generation).searched = Some(copies);
    }

    fn seen_mut(&mut self, session: &str, generation: &str) -> &mut Seen {
        let files = self.archives.entry(session.to_owned()).or_default();
        let place = files.iter().position(|file| file.generation == generation);
        let place = place.unwrap_or_else(|| {
            files.push(Seen {
                generation: generation.to_owned(),
                ..Seen::default()
            });
            files.len() - 1
        });
        &mut files[place]
    }

    /// The replaced generations with an entry of `session`. Each is needed as a
    /// whole. A file that is shorter than what the session has read of it is not
    /// the archive, but for example a copy from before the replacement.
    pub fn held(&self, session: &str) -> Vec<Unread> {
        let current = self.generation.as_deref().unwrap_or_default();
        let entries = self.pending.get(session).into_iter().flatten();
        entries
            .filter(|entry| !entry.is_in(current))
            .map(|entry| {
                let seen = self.seen(session, &entry.generation).cloned();
                let seen = seen.unwrap_or_default();
                let read = seen.read;
                let mut entry = entry.clone();
                entry.bytes = entry.bytes.max(entry.offset).max(read.unwrap_or(0));
                Unread {
                    entry,
                    read: 0,
                    again: read.is_some(),
                    copies: seen.copies,
                    searched: seen.searched,
                }
            })
            .collect()
    }

    /// The replaced generations that can hold lines which no round of `session`
    /// has read, oldest first: the one that its last round read, those that were
    /// current after it, and those that it has read since they were replaced,
    /// because each of them can still grow. One with an entry is not among them.
    pub fn unread(&self, session: &str) -> Vec<Unread> {
        let own = self.read.get(session);
        let is_done = own.is_some_and(|own| self.generation.as_ref() == Some(&own.generation));
        let is_own = |file: &Replaced| own.is_some_and(|own| own.generation == file.generation);
        let place = self.replaced.iter().position(is_own);
        // The file of the last round can be older than all that are listed.
        let older = own
            .filter(|_| place.is_none() && !is_done)
            .map(|own| Replaced {
                generation: own.generation.clone(),
                replaced_ms: self
                    .replaced
                    .first()
                    .map_or(i64::MAX, |file| file.replaced_ms),
                bytes: own.bytes,
            });
        let older = older.into_iter().map(|file| (file, true));
        let listed = self.replaced.iter().enumerate();
        let listed = listed.map(|(at, file)| (file.clone(), !is_done && at >= place.unwrap_or(0)));
        let held = self.pending.get(session).map_or(&[][..], Vec::as_slice);
        older
            .chain(listed)
            .filter(|(file, _)| !held.iter().any(|entry| entry.is_in(&file.generation)))
            .filter_map(|(file, is_new)| {
                let seen = self.seen(session, &file.generation).cloned();
                let seen = seen.unwrap_or_default();
                let again = seen.read;
                let read = match again {
                    Some(read) => read,
                    None if is_new => own.filter(|_| is_own(&file)).map_or(0, |own| own.bytes),
                    None => return None,
                };
                Some(Unread {
                    read,
                    again: again.is_some(),
                    copies: seen.copies,
                    searched: seen.searched,
                    entry: PendingEvidence {
                        generation: file.generation,
                        offset: 0,
                        replaced_ms: Some(file.replaced_ms),
                        reason: Reason::Unproven,
                        bytes: file.bytes.max(again.unwrap_or(0)),
                    },
                })
            })
            .collect()
    }
}

/// What a session keeps after a round.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Retained {
    pub entries: Vec<PendingEvidence>,
    /// How many archives that cannot be read the session no longer waits for,
    /// because of [`MAX_UNPROVEN`].
    pub given_up: usize,
}

/// The entries that a session keeps after a round.
///
/// `older` holds the entries that the round started with, each with the place
/// of its text in the text of the round, or `None` when its archive could not
/// be read. `current` is the current generation with its place. `pending` are
/// the offsets of the lines that a later round needs, ascending. `started_by`
/// tells whether a span within a place had started by a time.
///
/// `pending` cannot name a line whose only use is to verify a unit in an
/// archive that could not be read, and nobody knows all units of such an
/// archive: it can have grown after its last round. But the span on such a line
/// had started when the archive was replaced. While an archive cannot be read,
/// a later file with a span from before that time is therefore kept from its
/// entry on, and the current file, which can still grow, from its start. Files
/// with newer spans only are not needed, so a lost archive does not keep them.
pub fn retain(
    mut older: Vec<(PendingEvidence, Option<Range<u64>>)>,
    current: Option<(&str, Range<u64>)>,
    pending: &[u64],
    started_by: impl Fn(&Range<u64>, i64) -> bool,
) -> Retained {
    type Older = (PendingEvidence, Option<Range<u64>>);
    let first_in = |place: &Range<u64>| pending.iter().copied().find(|at| place.contains(at));
    let has_units = |(entry, place): &Older| match place {
        Some(place) => first_in(place).is_some(),
        None => entry.reason == Reason::Pending,
    };

    // The span that an archive was kept for is found, but the archive can still
    // hold lines that no round has read.
    let units: Vec<_> = older
        .iter()
        .filter(|older| has_units(older))
        .filter_map(|(entry, _)| entry.replaced_ms)
        .collect();
    for (entry, place) in &mut older {
        let replaced = entry.replaced_ms.unwrap_or(i64::MAX);
        if place.is_none()
            && entry.reason == Reason::MayVerify
            && !units.iter().any(|time| *time <= replaced)
        {
            entry.reason = Reason::Unproven;
        }
    }

    // The most recent ones are the most likely to come back.
    let unproven = |(entry, place): &Older| place.is_none() && entry.reason == Reason::Unproven;
    let given_up = older
        .iter()
        .filter(|older| unproven(older))
        .count()
        .saturating_sub(MAX_UNPROVEN);
    let mut left = given_up;
    older.retain(|older| {
        let drop = left > 0 && unproven(older);
        left -= usize::from(drop);
        !drop
    });

    // The archives that may need a span of a later file, each with the time of
    // its replacement and whether it has pending units. One that can be read
    // counts for its units, because what verifies them can lead through an
    // archive that cannot.
    let unreadable = older.iter().any(|(_, place)| place.is_none());
    let needing: Vec<(i64, bool)> = older
        .iter()
        .filter(|older| unreadable && (older.1.is_none() || has_units(older)))
        .filter_map(|older| Some((older.0.replaced_ms?, has_units(older))))
        .collect();
    let reason = |place: &Range<u64>, replaced_ms: Option<i64>| {
        // Only an archive that was replaced no later comes before this file.
        let may_verify = |units_only: bool| {
            needing
                .iter()
                .filter(|(time, units)| {
                    (*units || !units_only) && replaced_ms.is_none_or(|replaced| *time <= replaced)
                })
                .map(|(time, _)| *time)
                .max()
                .is_some_and(|time| started_by(place, time))
        };
        if first_in(place).is_some() {
            Some(Reason::Pending)
        } else if may_verify(true) {
            Some(Reason::MayVerify)
        } else if may_verify(false) {
            Some(Reason::Unproven)
        } else {
            None
        }
    };

    let mut entries = Vec::new();
    for (mut entry, place) in older {
        if let Some(place) = place {
            let Some(reason) = reason(&place, entry.replaced_ms) else {
                continue;
            };
            entry.reason = reason;
            if let Some(first) = first_in(&place)
                && !unreadable
            {
                entry.offset += first - place.start;
            }
        }
        entries.push(entry);
    }
    if let Some((generation, place)) = current {
        let first = first_in(&place);
        if unreadable || first.is_some() {
            entries.push(PendingEvidence {
                generation: generation.to_owned(),
                offset: match first {
                    Some(first) if !unreadable => first - place.start,
                    _ => 0,
                },
                replaced_ms: None,
                reason: reason(&place, None).unwrap_or(Reason::Unproven),
                bytes: 0,
            });
        }
    }
    Retained { entries, given_up }
}

/// The state file of one source path under the data repository.
///
/// # Errors
/// Fails when the source path cannot be canonicalized.
pub fn state_path(data_root: &Path, source: &Path) -> Result<PathBuf, String> {
    let canonical = match fs::canonicalize(source) {
        Ok(path) => path,
        Err(_) if source.is_absolute() => source.to_path_buf(),
        Err(_) => std::env::current_dir()
            .map(|cwd| cwd.join(source))
            .map_err(|err| format!("无法解析源文件路径 {}: {err}", source.display()))?,
    };
    let mut hasher = Sha256::new();
    hasher.update(b"art-copilot-watch-state-v1");
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let mut key = String::with_capacity(32);
    for byte in &digest[..16] {
        key.push_str(&format!("{byte:02x}"));
    }
    Ok(data_root
        .join(".art")
        .join("copilot-watch")
        .join(format!("{key}.json")))
}

/// What the files beside the current one hold of a replaced generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Archive {
    Found(String),
    /// No file has its first line, or one cannot be read.
    Missing,
    /// The file is not UTF-8. This is the text before the first line that is not.
    NotText(String),
    /// Files have its first line, but none is known to be the whole one.
    Ambiguous,
}

/// Find the archive of a generation among `copies`, the files with its first
/// line. A round has read `bytes` bytes of it.
///
/// A file can have been copied before its rotation, and a copy can go on with
/// the files that followed. The longest file is then the one that has every
/// line, as long as the others only stop earlier. A file that is shorter than
/// what a round has read is not the archive, but it still has to agree.
pub fn archive(mut copies: Vec<Vec<u8>>, bytes: u64) -> Archive {
    copies.sort_by_key(Vec::len);
    let Some(whole) = copies.pop() else {
        return Archive::Missing;
    };
    if (whole.len() as u64) < bytes || !copies.iter().all(|copy| whole.starts_with(copy)) {
        return Archive::Ambiguous;
    }
    replaced_text(whole)
}

/// The text of a replaced file.
///
/// Half a line at its end is not part of the text. A process that was stopped
/// while it wrote leaves it, and one that still writes to the file completes it,
/// which a later round finds.
fn replaced_text(mut bytes: Vec<u8>) -> Archive {
    let whole_lines = |bytes: &[u8]| {
        let last = bytes.iter().rposition(|byte| *byte == b'\n');
        last.map_or(0, |at| at + 1)
    };
    let last = whole_lines(&bytes);
    if serde_json::from_slice::<serde::de::IgnoredAny>(&bytes[last..]).is_err() {
        bytes.truncate(last);
    }
    String::from_utf8(bytes).map_or_else(
        |err| {
            let text = &err.as_bytes()[..err.utf8_error().valid_up_to()];
            let text = &text[..whole_lines(text)];
            Archive::NotText(String::from_utf8_lossy(text).into_owned())
        },
        Archive::Found,
    )
}

/// How many of the first `bytes` bytes of `text` a file still has after it was
/// corrected: its lines up to there, if an import `takes` them, or else those
/// before the first one that it does not take.
///
/// Only these count as read. A session does not mind a wrong line of another one
/// as long as it has nothing to import, and the corrected file can be shorter.
pub fn sound_part(text: &str, bytes: u64, takes: impl Fn(&str) -> bool) -> u64 {
    let ends = text.match_indices('\n').map(|(at, _)| at);
    let ends: Vec<_> = ends
        .chain([text.len()])
        .take_while(|end| *end as u64 <= bytes)
        .collect();
    let is_sound = |end: &usize| takes(&text[..*end]);
    // Mostly, all of them are sound.
    let sound = match ends.last() {
        Some(last) if is_sound(last) => ends.len(),
        _ => ends.partition_point(is_sound),
    };
    sound.checked_sub(1).map_or(0, |last| ends[last] as u64)
}

/// The generation fingerprint of a file: its first line, or `None` if empty.
///
/// Appending keeps the first line; rotation or truncation rewrites it.
pub fn generation_fingerprint(bytes: &[u8]) -> Option<String> {
    let first = bytes
        .split(|byte| *byte == b'\n')
        .next()
        .filter(|line| !line.is_empty())?;
    let mut hasher = Sha256::new();
    hasher.update(b"art-copilot-watch-generation-v1");
    hasher.update(first);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        out.push_str(&format!("{byte:02x}"));
    }
    Some(out)
}

/// Read the state of one source, or the default when it has none.
///
/// # Errors
/// Fails when an existing state file cannot be read or parsed.
pub fn load(path: &Path) -> Result<WatchState, String> {
    if !path.exists() {
        return Ok(WatchState::default());
    }
    let text = fs::read_to_string(path)
        .map_err(|err| format!("读取 watcher 状态 {} 失败: {err}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|err| format!("解析 watcher 状态 {} 失败: {err}", path.display()))
}

/// Atomically persist the state of one source.
///
/// # Errors
/// Fails when the state directory or file cannot be written.
pub fn save(path: &Path, state: &WatchState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("创建 watcher 状态目录 {} 失败: {err}", parent.display()))?;
    }
    let text =
        serde_json::to_string(state).map_err(|err| format!("序列化 watcher 状态失败: {err}"))?;
    crate::fs_atomic::write_bytes_atomic(path, format!("{text}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        generation: &str,
        offset: u64,
        replaced_ms: Option<i64>,
        reason: Reason,
    ) -> PendingEvidence {
        PendingEvidence {
            generation: generation.into(),
            offset,
            replaced_ms,
            reason,
            bytes: 0,
        }
    }

    #[test]
    fn an_entry_without_a_time_counts_as_replaced_at_the_next_round() {
        let mut state: WatchState = serde_json::from_str(
            r#"{"generation":"b","committed_offset":5,"bindings":{},"pending":{
                "one":[{"generation":"b","offset":0},{"generation":"a","offset":3}],
                "two":[{"generation":"b","offset":4}]}}"#,
        )
        .unwrap();
        assert_eq!(
            state.pending["one"],
            [
                entry("b", 0, None, Reason::Pending),
                entry("a", 3, None, Reason::Pending)
            ]
        );
        // The time of each entry is the first round that found it replaced,
        // whichever session that round served.
        for (generation, now, committed, times) in [
            ("b", 10, 5, [None, Some(10), None]),
            ("c", 20, 0, [Some(20), Some(10), Some(20)]),
            ("d", 30, 0, [Some(20), Some(10), Some(20)]),
        ] {
            state.enter(Some(generation.into()), now);
            assert_eq!(state.committed_offset, committed, "{generation}");
            let found: Vec<_> = state
                .pending
                .values()
                .flatten()
                .map(|entry| entry.replaced_ms)
                .collect();
            assert_eq!(found, times, "{generation}");
        }
    }

    #[test]
    fn the_times_of_the_entries_follow_the_order_of_the_generations() {
        let mut state = WatchState {
            generation: Some("b".into()),
            pending: BTreeMap::from([(
                "one".into(),
                vec![
                    entry("a", 0, Some(50), Reason::Pending),
                    entry("b", 0, None, Reason::Unproven),
                ],
            )]),
            ..WatchState::default()
        };
        // The clock was set back.
        state.enter(Some("c".into()), 20);
        assert_eq!(state.pending["one"][1].replaced_ms, Some(50));
        // The file is back in place.
        state.enter(Some("b".into()), 60);
        assert_eq!(state.pending["one"][1].replaced_ms, None);
    }

    #[test]
    fn a_session_has_not_read_the_files_after_its_last_round() {
        let read = |state: &mut WatchState, session: &str, bytes: u64| {
            let generation = state.generation.clone().unwrap();
            let place = ReadTo { generation, bytes };
            state.read.insert(session.into(), place);
        };
        let unread = |state: &WatchState, session: &str| -> Vec<(String, u64, Option<i64>)> {
            let files = state.unread(session).into_iter();
            files
                .map(|file| {
                    assert_eq!(file.entry.offset, 0);
                    assert_eq!(file.entry.reason, Reason::Unproven);
                    (file.entry.generation, file.read, file.entry.replaced_ms)
                })
                .collect()
        };
        let mut state = WatchState::default();
        state.enter(Some("a".into()), 10);
        read(&mut state, "one", 5);
        assert_eq!(unread(&state, "one"), []);
        assert_eq!(unread(&state, "new"), []);
        state.enter(Some("b".into()), 20);
        read(&mut state, "two", 7);
        state.enter(Some("c".into()), 30);
        let (a, b) = (("a".into(), 0, Some(20)), ("b".into(), 0, Some(30)));
        assert_eq!(unread(&state, "new"), [a, b.clone()]);
        let a = ("a".into(), 5, Some(20));
        assert_eq!(unread(&state, "one"), [a, b.clone()]);
        assert_eq!(unread(&state, "two"), [("b".into(), 7, Some(30))]);
        // What the session waits for anyway is not read twice.
        let held = entry("a", 0, Some(20), Reason::Pending);
        state.pending.insert("one".into(), vec![held]);
        assert_eq!(unread(&state, "one"), [b]);

        // Only the most recent files are listed, but the one of the last round
        // is always known.
        for number in 0..20 {
            state.enter(Some(number.to_string()), 40);
        }
        assert_eq!(state.replaced.len(), MAX_REPLACED);
        let files = unread(&state, "two");
        assert_eq!(files.len(), MAX_REPLACED + 1);
        assert_eq!(files[0], ("b".into(), 7, Some(40)));
        assert_eq!(files[1].0, "11");
        // A file that is back in place is not replaced any more.
        state.enter(Some("18".into()), 50);
        let listed: Vec<_> = state.replaced.iter().map(|file| &file.generation).collect();
        assert_eq!(listed, ["11", "12", "13", "14", "15", "16", "17", "19"]);
    }

    #[test]
    fn a_file_that_was_read_after_its_replacement_is_looked_at_again() {
        let unread = |state: &WatchState, session: &str| -> Vec<(String, u64, bool, u64)> {
            let files = state.unread(session).into_iter();
            files
                .map(|file| {
                    let bytes = file.entry.bytes;
                    (file.entry.generation, file.read, file.again, bytes)
                })
                .collect()
        };
        let read = |state: &mut WatchState, bytes: u64| {
            let generation = state.generation.clone().unwrap();
            state
                .read
                .insert("one".into(), ReadTo { generation, bytes });
        };
        let mut state = WatchState::default();
        assert!(!state.is_known());
        state.enter(Some("a".into()), 10);
        assert!(state.is_known());
        read(&mut state, 5);

        // The file was renamed, and there is no other one yet.
        state.enter(None, 20);
        assert_eq!(unread(&state, "one"), [("a".into(), 5, false, 5)]);
        state.read_archive("one", "a", Some(6));
        state.read_archive("one", "a", Some(8));
        assert_eq!(state.archive_read("one", "a"), Some(8));
        assert_eq!(unread(&state, "one"), [("a".into(), 8, true, 8)]);
        // Another session has not read it.
        assert_eq!(state.archive_read("two", "a"), None);
        assert_eq!(unread(&state, "two"), [("a".into(), 0, false, 5)]);

        // It can still grow when the session is in the next file.
        state.enter(Some("b".into()), 30);
        read(&mut state, 3);
        let a = ("a".to_owned(), 8, true, 8);
        assert_eq!(unread(&state, "one"), std::slice::from_ref(&a));
        state.enter(Some("c".into()), 40);
        assert_eq!(unread(&state, "one"), [a, ("b".into(), 3, false, 3)]);
        // What the session waits for is not among them.
        let held = entry("a", 0, Some(20), Reason::Pending);
        state.pending.insert("one".into(), vec![held]);
        assert_eq!(unread(&state, "one"), [("b".into(), 3, false, 3)]);
        state.pending.clear();

        // A file that is back in place grows as the current one. What was read
        // of it before does not count when it is replaced again.
        state.enter(Some("a".into()), 50);
        assert_eq!(state.archives, BTreeMap::new());
        read(&mut state, 9);
        state.enter(Some("d".into()), 60);
        assert_eq!(unread(&state, "one"), [("a".into(), 9, false, 9)]);
    }

    #[test]
    fn a_session_forgets_the_files_that_are_not_listed_any_more() {
        let mut state = WatchState::default();
        for number in 0..20 {
            state.enter(Some(number.to_string()), number);
            for file in state.unread("one") {
                state.read_archive("one", &file.entry.generation, Some(1));
            }
            let generation = number.to_string();
            let place = ReadTo {
                generation,
                bytes: 1,
            };
            state.read.insert("one".into(), place);
        }
        assert_eq!(state.archives["one"].len(), MAX_REPLACED);
        // The one that its last round read is never forgotten.
        state.enter(None, 20);
        state.read_archive("one", "19", Some(2));
        for number in 20..40 {
            state.enter(Some(number.to_string()), number);
        }
        assert_eq!(state.archives["one"].len(), 1);
        let first = &state.unread("one")[0];
        assert_eq!((first.read, first.again), (2, true));
    }

    #[test]
    fn a_file_that_a_session_waits_for_is_not_shorter_than_what_it_has_read() {
        let mut state = WatchState::default();
        state.enter(Some("a".into()), 0);
        let mut older = entry("a", 4, None, Reason::Pending);
        older.replaced_ms = Some(1);
        let kept = vec![older, entry("b", 0, None, Reason::Pending)];
        state.pending.insert("one".into(), kept);
        // It is older than all files that are listed.
        for number in 0..20 {
            state.enter(Some(number.to_string()), number);
            state.read_archive("two", "a", Some(5));
            let held = state.held("one");
            let read = (number > 0).then_some(9);
            assert_eq!(held[0].entry.bytes, read.unwrap_or(4), "{number}");
            assert_eq!((held[0].read, held[0].again), (0, read.is_some()));
            state.read_archive("one", "a", Some(9));
        }
        assert_eq!(state.archives["one"].len(), 1);
        // The current file is not among them.
        state.enter(Some("b".into()), 30);
        let held: Vec<_> = state.held("one").into_iter().collect();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].entry.generation, "a");
        // What was read of it does not count any more after its correction.
        state.read_archive("one", "a", None);
        assert_eq!(state.held("one")[0].entry.bytes, 4);
    }

    #[test]
    fn a_file_has_changed_when_other_copies_are_there() {
        let file = |copies: &[Copy]| Unread {
            entry: entry("a", 0, Some(1), Reason::Pending),
            read: 5,
            again: true,
            copies: copies.to_vec(),
            searched: None,
        };
        let (short, whole) = ((5, 1), (7, 2));
        for (before, now, has_changed, has_grown) in [
            (&[][..], &[][..], false, false),
            (&[whole], &[], false, false),
            (&[whole], &[whole], false, false),
            (&[], &[whole], true, true),
            (&[], &[short], true, false),
            (&[short], &[whole], true, true),
            // Corrected without another length, or a wrong copy is gone.
            (&[(7, 1)], &[whole], true, true),
            (&[short, whole], &[whole], true, true),
        ] {
            let file = file(before);
            let found = (file.has_changed(now), file.has_grown(now));
            assert_eq!(found, (has_changed, has_grown), "{before:?} {now:?}");
        }
    }

    #[test]
    fn a_replaced_file_has_the_length_that_the_last_round_of_any_session_read() {
        let mut state = WatchState::default();
        state.enter(Some("a".into()), 10);
        for (session, bytes) in [("one", 5), ("two", 9)] {
            let generation = "a".into();
            state
                .read
                .insert(session.into(), ReadTo { generation, bytes });
        }
        let kept = |reason| {
            vec![
                entry("older", 3, Some(5), reason),
                entry("a", 4, None, reason),
            ]
        };
        state.pending.insert("one".into(), kept(Reason::Pending));
        state.enter(Some("b".into()), 20);
        let lengths = |entries: &[PendingEvidence]| -> Vec<(u64, u64)> {
            let entries = entries.iter();
            entries.map(|entry| (entry.offset, entry.bytes)).collect()
        };
        assert_eq!(lengths(&state.pending["one"]), [(3, 0), (0, 9)]);
        for (session, read) in [("two", 9), ("new", 0)] {
            let unread = state.unread(session);
            assert_eq!(unread.len(), 1, "{session}");
            assert_eq!((unread[0].read, unread[0].entry.bytes), (read, 9));
        }
        // It stays known when the file is replaced again.
        state.enter(Some("c".into()), 30);
        assert_eq!(lengths(&state.pending["one"]), [(3, 0), (0, 9)]);
        assert_eq!(state.unread("two")[0].entry.bytes, 9);
    }

    #[test]
    fn the_archive_is_the_longest_of_the_files_that_agree() {
        let find = |copies: &[&[u8]], bytes: u64| {
            let copies = copies.iter().map(|copy| copy.to_vec()).collect();
            archive(copies, bytes)
        };
        let found = |text: &str| Archive::Found(text.into());
        assert_eq!(find(&[], 0), Archive::Missing);
        // Earlier copies, also one that was made in the middle of a line.
        let files: [&[u8]; 4] = [b"{}\n", b"{}\n{}\n[]\n", b"{}\n{", b"{}\n{}\n[]\n"];
        assert_eq!(find(&files, 0), found("{}\n{}\n[]\n"));
        assert_eq!(find(&files, 9), found("{}\n{}\n[]\n"));
        // None of them has everything that was read.
        assert_eq!(find(&files, 10), Archive::Ambiguous);
        // They go on in different ways. One that is too short to be the archive
        // still shows that the other one may not be it.
        let files: [&[u8]; 2] = [b"{}\n[]\n[]\n", b"{}\n{}\n"];
        for bytes in [0, 6, 7, 9] {
            assert_eq!(find(&files, bytes), Archive::Ambiguous);
        }

        // Half a line at the end is not part of the text.
        for (bytes, text) in [
            (&b"{}\n{\"a\":1}"[..], "{}\n{\"a\":1}"),
            (b"{}\n{\"a\":", "{}\n"),
            (b"{}\n{\"a\":\"\xc3", "{}\n"),
            (b"{\"a\":", ""),
        ] {
            assert_eq!(find(&[bytes], bytes.len() as u64), found(text));
        }
        for (bytes, text) in [
            (&b"{\"a\":\"\xc3\"}\n{}\n"[..], ""),
            (b"{}\n[]\n{\"a\":\"\xc3\"}\n{}\n", "{}\n[]\n"),
        ] {
            assert_eq!(find(&[bytes], 0), Archive::NotText(text.into()));
        }
    }

    #[test]
    fn a_corrected_file_has_the_lines_before_the_first_wrong_one() {
        let part = |text: &str, bytes: u64| {
            let sound = sound_part(text, bytes, |part| !part.contains('x'));
            // It stays the same when the file is refused again.
            assert_eq!(sound_part(text, sound, |part| !part.contains('x')), sound);
            sound
        };
        // The wrong line was added after the last round.
        for (bytes, sound) in [(0, 0), (2, 2), (3, 2), (5, 5), (6, 5)] {
            assert_eq!(part("{}\n[]\nx\n{}\n", bytes), sound, "{bytes}");
        }
        // It was read, but it did not matter to the session then.
        for bytes in [7, 8, 11] {
            assert_eq!(part("{}\n[]\nx\n{}\n", bytes), 5, "{bytes}");
        }
        assert_eq!(part("x\n{}\n", 5), 0);
        // The last line need not have an end yet.
        assert_eq!(part("{}\n[]", 5), 5);
        assert_eq!(part("", 0), 0);
    }

    #[test]
    fn only_files_with_a_span_from_before_wait_for_an_unreadable_archive() {
        let lost = entry("lost", 3, Some(100), Reason::Pending);
        let next = entry("next", 5, Some(200), Reason::MayVerify);
        let after = entry("after", 0, Some(300), Reason::Unproven);
        // The spans of `next` started at 90, those of `after` at 150, and
        // those of the current file at 250.
        let started_by = |place: &Range<u64>, time: i64| match place.start {
            0 => time >= 90,
            10 => time >= 150,
            _ => time >= 250,
        };
        let kept = |first: Option<Range<u64>>, second: Option<Range<u64>>, pending: &[u64]| {
            let older = vec![
                (lost.clone(), first),
                (next.clone(), second),
                (after.clone(), Some(10..20)),
            ];
            let kept = retain(older, Some(("current", 20..30)), pending, started_by);
            assert_eq!(kept.given_up, 0);
            kept.entries
        };
        let growing = entry("current", 0, None, Reason::Unproven);

        // Only `next` can hold a span that `lost` needs. It stays as it is,
        // also when a pending line comes later in it.
        assert_eq!(
            kept(None, Some(0..10), &[]),
            [lost.clone(), next.clone(), growing.clone()]
        );
        let pending = entry("next", 5, Some(200), Reason::Pending);
        let may_verify = entry("after", 0, Some(300), Reason::MayVerify);
        assert_eq!(
            kept(None, Some(0..10), &[8]),
            [lost.clone(), pending, may_verify, growing.clone()]
        );
        // `next` can have grown, so `after` can hold a span for that part.
        assert_eq!(
            kept(None, None, &[]),
            [lost.clone(), next.clone(), after.clone(), growing]
        );

        // Nothing is pending any more. `next` can still have grown.
        let unproven = entry("next", 5, Some(200), Reason::Unproven);
        let growing = entry("current", 0, None, Reason::Unproven);
        assert_eq!(
            kept(Some(0..0), None, &[]),
            [unproven, after.clone(), growing]
        );
        assert_eq!(kept(Some(0..0), Some(0..10), &[]), []);
        // Every archive can be read: only pending lines count.
        assert_eq!(
            kept(Some(0..0), Some(0..10), &[8, 24]),
            [
                entry("next", 13, Some(200), Reason::Pending),
                entry("current", 4, None, Reason::Pending)
            ]
        );
    }

    #[test]
    fn a_lost_archive_does_not_make_the_state_grow() {
        // Which of the later archives are lost too. A round finds each file
        // some time after it was started, so its first spans are older than
        // the time at which the file before it counts as replaced.
        for (name, step) in [("none", 0), ("every one", 1), ("every other one", 2)] {
            let is_lost = |number: i64| step > 0 && number % step == 0;
            let mut state = WatchState::default();
            state.enter(Some("0".into()), 0);
            let lost = entry("0", 0, None, Reason::Pending);
            state.pending.insert("one".into(), vec![lost]);
            let mut sizes = Vec::new();
            for number in 1..60_i64 {
                let generation = number.to_string();
                state.enter(Some(generation.clone()), number * 100);
                // The text of generation `n` is the place `n..n + 1`.
                let number_of = |entry: &PendingEvidence| entry.generation.parse::<i64>().unwrap();
                let place = |number: i64| number as u64..number as u64 + 1;
                let older = state.pending["one"]
                    .iter()
                    .filter(|entry| !entry.is_in(&generation))
                    .map(|entry| {
                        let number = number_of(entry);
                        let readable = number != 0 && !is_lost(number);
                        (entry.clone(), readable.then(|| place(number)))
                    })
                    .collect();
                let current = Some((generation.as_str(), place(number)));
                let kept = retain(older, current, &[], |place, time| {
                    place.start as i64 * 100 - 10 <= time
                });
                assert_eq!(kept.entries[0].generation, "0", "{name}");
                sizes.push((kept.entries.len(), kept.given_up));
                state.pending.insert("one".into(), kept.entries);
            }
            assert_eq!(sizes[30], sizes[28], "{name}");
            assert_eq!(sizes[30], sizes[58], "{name}");
            let lost = (1..60).filter(|number| is_lost(*number)).count();
            let given_up: usize = sizes.iter().map(|(_, given_up)| given_up).sum();
            // The first file after the lost one holds a span that it may need.
            let expected = lost.saturating_sub(MAX_UNPROVEN + 1);
            assert!(given_up.abs_diff(expected) <= 1, "{name}: {given_up}");
        }
    }

    #[test]
    fn appending_keeps_generation_but_rotation_changes_it() {
        let growing = b"{\"a\":1}\n";
        let appended = b"{\"a\":1}\n{\"a\":2}\n";
        assert_eq!(
            generation_fingerprint(growing),
            generation_fingerprint(appended)
        );
        let rotated = b"{\"a\":9}\n";
        assert_ne!(
            generation_fingerprint(growing),
            generation_fingerprint(rotated)
        );
        assert_eq!(generation_fingerprint(b""), None);
    }

    #[test]
    fn state_round_trips_and_defaults_when_absent() {
        let dir = std::env::temp_dir().join(format!(
            "art-copilot-watch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("state.json");
        assert_eq!(load(&path).unwrap(), WatchState::default());
        let state = WatchState {
            generation: Some("generation".into()),
            committed_offset: 42,
            pending: BTreeMap::from([(
                "src".into(),
                vec![
                    entry("older", 7, Some(9), Reason::MayVerify),
                    entry("generation", 0, None, Reason::Pending),
                ],
            )]),
            bindings: BTreeMap::from([("src".into(), "run".into())]),
            read: BTreeMap::from([(
                "src".into(),
                ReadTo {
                    generation: "generation".into(),
                    bytes: 42,
                },
            )]),
            replaced: vec![Replaced {
                generation: "older".into(),
                replaced_ms: 9,
                bytes: 7,
            }],
            archives: BTreeMap::from([(
                "src".into(),
                vec![Seen {
                    generation: "older".into(),
                    read: Some(7),
                    copies: vec![(7, 1), (9, 2)],
                    searched: Some(vec![(8, 3)]),
                }],
            )]),
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path).unwrap(), state);
        let _ = fs::remove_dir_all(dir);
    }
}
