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
    /// Every line of this one had been written by then, so each of its spans
    /// had started, and so had every span that verifies one of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_ms: Option<i64>,
    /// Why the entry is kept, as of the last round that read the generation.
    #[serde(default, skip_serializing_if = "Reason::is_pending")]
    pub reason: Reason,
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
            .fold(now_ms, i64::max);
        for entry in self.pending.values_mut().flatten() {
            if entry.is_in(current) {
                entry.replaced_ms = None;
            } else {
                entry.replaced_ms.get_or_insert(now_ms);
            }
        }
        self.generation = generation;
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
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path).unwrap(), state);
        let _ = fs::remove_dir_all(dir);
    }
}
