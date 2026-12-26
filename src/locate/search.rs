//! Fixed-depth source layouts. Pathnames are display material, not identity.
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use agent_run_tracker::adapters::claude_transcript;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Error, Layout, Query, Result, Snapshot, platform};
use crate::{CodexUsage, Selection, SourceLog, read_source};

pub(super) fn find(query: &Query, layout: Layout) -> Result<(usize, Option<Snapshot>)> {
    let root = platform::root(&query.sessions_root)?;
    let mut search = Search {
        query,
        layout,
        count: 0,
        selected: None,
    };
    search.walk(&root, &query.sessions_root, 0)?;
    let Some(candidate) = search.selected else {
        return Ok((search.count, None));
    };
    let root_id = platform::identity(&root)?;
    let mut dir = platform::root(&query.sessions_root)?;
    if platform::identity(&dir)? != root_id {
        return Err(Error::StaleSelection);
    }
    let path = candidate.path;
    for part in path
        .parent()
        .ok_or(Error::UnsafePath)?
        .strip_prefix(&query.sessions_root)
        .map_err(|_| Error::UnsafePath)?
        .components()
    {
        dir = platform::child(&dir, part.as_os_str(), true)?;
    }
    if layout == Layout::MiniMax && manifest(&dir)? != query.source_anchor {
        return Err(Error::IdentityConflict);
    }
    // Read the unique selection through the same handle used to verify it.
    // MiniMax message files need never be opened for a miss or ambiguity.
    let file = platform::child(&dir, path.file_name().ok_or(Error::UnsafePath)?, false)?;
    let mut object = platform::identity(&file)?;
    let size = file.metadata()?.len();
    if let Some(proof) = &candidate.proof
        && (size != proof.size || platform::identity(&proof.file)? != object)
    {
        return Err(Error::StaleSelection);
    }
    let mut text = String::new();
    (&file)
        .take(size)
        .read_to_string(&mut text)
        .map_err(read_error)?;
    if text.len() as u64 != size || file.metadata()?.len() < size {
        return Err(Error::StaleSelection);
    }
    let mut complete = text.len();
    if let Some(proof) = candidate.proof {
        if Sha256::digest(text.as_bytes())[..] != proof.digest {
            return Err(Error::StaleSelection);
        }
        complete = proof.complete;
    }
    object.extend(root_id);
    let mut snapshot = Snapshot {
        path,
        object,
        text,
        complete,
    };
    validate(&mut snapshot, layout, &query.source_anchor)?;
    Ok((1, Some(snapshot)))
}

struct Candidate {
    path: PathBuf,
    proof: Option<Proof>,
}

// Hold the first matching file open to prevent file-ID reuse during enumeration.
struct Proof {
    file: File,
    size: u64,
    complete: usize,
    digest: [u8; 32],
}

struct Search<'a> {
    query: &'a Query,
    layout: Layout,
    count: usize,
    selected: Option<Candidate>,
}

impl Search<'_> {
    fn walk(&mut self, dir: &File, path: &Path, depth: usize) -> Result<()> {
        let levels = match self.layout {
            Layout::MiniMax => 4,
            Layout::Codex => 3,
            Layout::Claude => 1,
        };
        if self.layout == Layout::MiniMax && depth == levels {
            let names = platform::entries(dir)?;
            if !names
                .iter()
                .any(|e| e.name == "manifest.json" || e.name == "messages.jsonl")
            {
                return Ok(());
            }
            if manifest(dir)? == self.query.source_anchor {
                self.record(path.join("messages.jsonl"), None);
            }
            return Ok(());
        }
        for entry in platform::entries(dir)? {
            let name = &entry.name;
            if depth == levels {
                if Path::new(name).extension() != Some(OsStr::new("jsonl")) {
                    continue;
                }
                if entry.unsafe_type || entry.directory {
                    return Err(Error::UnsafePath);
                }
                self.consider(dir, path, name)?;
                continue;
            }
            if self.layout != Layout::Claude && depth < 3 {
                let digits = if depth == 0 { 4 } else { 2 };
                let bytes = name.as_encoded_bytes();
                if bytes.len() != digits || !bytes.iter().all(u8::is_ascii_digit) {
                    continue;
                }
            }
            if entry.unsafe_type {
                return Err(Error::UnsafePath);
            }
            if !entry.directory {
                continue;
            }
            let child = platform::child(dir, name, true)?;
            self.walk(&child, &path.join(name), depth + 1)?;
        }
        Ok(())
    }

    fn consider(&mut self, dir: &File, path: &Path, name: &OsStr) -> Result<()> {
        let file = platform::child(dir, name, false)?;
        let size = file.metadata()?.len();
        // Bound a live file to the observed length. A short read cannot
        // establish that a second matching session is absent.
        let mut reader = BufReader::new((&file).take(size));
        let hit = probe(&mut reader, self.layout, &self.query.source_anchor)?;
        if reader.get_ref().limit() != 0 {
            return Err(Error::SearchIncomplete);
        }
        if let Some((complete, digest)) = hit {
            self.record(
                path.join(name),
                Some(Proof {
                    file,
                    size,
                    complete,
                    digest,
                }),
            );
        }
        Ok(())
    }

    fn record(&mut self, path: PathBuf, proof: Option<Proof>) {
        self.count += 1;
        self.selected = (self.count == 1).then_some(Candidate { path, proof });
    }
}

fn read_error(error: std::io::Error) -> Error {
    match error.kind() {
        std::io::ErrorKind::InvalidData => Error::InvalidLog,
        _ => Error::AccessFailed,
    }
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(rename = "sessionId")]
    id: String,
}

fn manifest(dir: &File) -> Result<String> {
    let file = platform::child(dir, OsStr::new("manifest.json"), false).map_err(|e| match e {
        Error::MissingLog => Error::MissingManifest,
        _ => e,
    })?;
    let manifest: Manifest = serde_json::from_reader(BufReader::new(file)).map_err(|e| {
        if e.is_io() {
            Error::AccessFailed
        } else {
            Error::InvalidManifest
        }
    })?;
    if manifest.id.trim().is_empty() {
        return Err(Error::InvalidManifest);
    }
    Ok(manifest.id)
}

// Skip message bodies, tool inputs and results while looking for an ID.
// Retain the distinction between a missing field and a null parentUuid.
struct Header(&'static [&'static str]);

impl<'de> Visitor<'de> for Header {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a session record")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Value, A::Error> {
        let mut fields = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if !self.0.contains(&key.as_str()) {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            let value = if key == "payload" {
                let raw: &serde_json::value::RawValue = map.next_value()?;
                if raw.get().starts_with('{') {
                    let mut decoder = serde_json::Deserializer::from_str(raw.get());
                    decoder
                        .deserialize_map(Header(&["id", "session_id", "thread_id"]))
                        .map_err(serde::de::Error::custom)?
                } else {
                    Value::Null
                }
            } else {
                map.next_value()?
            };
            if fields.insert(key, value).is_some() {
                return Err(serde::de::Error::custom("duplicate identity field"));
            }
        }
        Ok(Value::Object(fields))
    }
}

fn header(line: &str, layout: Layout) -> serde_json::Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_str(line);
    let fields = match layout {
        Layout::Codex => Header(&["type", "payload"]),
        Layout::Claude => Header(&[
            "type",
            "sessionId",
            "session_id",
            "uuid",
            "parentUuid",
            "isSidechain",
            "agentId",
            "version",
        ]),
        Layout::MiniMax => unreachable!("MiniMax uses manifest identity"),
    };
    let record = deserializer.deserialize_map(fields)?;
    deserializer.end()?;
    Ok(record)
}

// Match only native evidence. A CLI override must never create a match.
fn probe(
    mut reader: impl BufRead,
    layout: Layout,
    expected: &str,
) -> Result<Option<(usize, [u8; 32])>> {
    let mut line = String::new();
    let mut hash = Sha256::new();
    let mut complete = 0;
    let mut target = false;
    let mut other = false;
    let mut primary = false;
    let mut evidence = false;
    let mut modern = false;
    loop {
        line.clear();
        let len = reader.read_line(&mut line).map_err(read_error)?;
        if len == 0 {
            break;
        }
        hash.update(line.as_bytes());
        let content = line.trim_start_matches('\u{feff}').trim();
        if content.is_empty() {
            complete += len;
            continue;
        }
        let record = match header(content, layout) {
            Ok(value) => value,
            Err(e) if e.is_eof() && !line.ends_with('\n') && layout != Layout::Claude => break,
            Err(_) => return Err(Error::InvalidLog),
        };
        complete += len;
        let id = match layout {
            Layout::MiniMax => unreachable!("MiniMax uses manifest identity"),
            Layout::Codex => match record["type"].as_str() {
                Some("session_meta") => {
                    modern |= record["payload"]["session_id"].as_str().is_some()
                        && record["payload"]["id"].as_str().is_some();
                    record["payload"]["id"].as_str()
                }
                // A shared root session cannot select every child file.
                // The adapter separately verifies both identities on a hit.
                Some("token_usage_record") if modern => record["payload"]["thread_id"].as_str(),
                Some("token_usage_record") => record["payload"]["session_id"].as_str(),
                _ => None,
            },
            Layout::Claude => {
                if !claude_transcript::is_transcript_record(&record)
                    || (record["sessionId"].as_str() == Some(expected)
                        && claude_transcript::engine(&record)
                            .is_some_and(|v| v < claude_transcript::MIN_ENGINE))
                {
                    return Err(Error::InvalidLog);
                }
                primary |= record["sessionId"].as_str() == Some(expected)
                    && claude_transcript::has_envelope(&record)
                    && record.get("isSidechain").is_none_or(|v| v == false)
                    && record.get("agentId").is_none_or(|v| v.is_null() || v == "");
                record["sessionId"].as_str()
            }
        };
        if let Some(native) = id.filter(|s| !s.trim().is_empty()) {
            evidence = true;
            target |= native == expected;
            other |= native != expected;
        }
    }
    if !evidence {
        return Err(Error::InsufficientEvidence);
    }
    if target && other {
        return Err(if layout == Layout::Claude {
            Error::MixedSessionIds
        } else {
            Error::IdentityConflict
        });
    }
    if other {
        return Ok(None);
    }
    if layout == Layout::Claude && !primary {
        return Err(Error::InsufficientEvidence);
    }
    Ok(Some((complete, hash.finalize().into())))
}

// Reuse the existing readers on verified bytes. Do not expose their diagnostics:
// an error in an untrusted transcript can contain attacker-controlled fields.
fn validate(snapshot: &mut Snapshot, layout: Layout, anchor: &str) -> Result<()> {
    // Claude's envelope and engine were checked in probe. Only the actual
    // request filter can decide whether inherited usage belongs to this Run.
    if layout == Layout::Claude {
        return Ok(());
    }
    if snapshot.text.trim().is_empty() {
        return Err(Error::InsufficientEvidence);
    }
    let log = SourceLog {
        adapter: layout.adapter(),
        file: &snapshot.path,
        execution_id: None,
        counter_start: "0",
        source_anchor: Some(anchor),
        selection: Selection::default(),
    };
    // Lookup has no ordinal bounds. Only inspect can decide whether an
    // overlap between cumulative and response usage affects its selection.
    let output = read_source(
        &log,
        crate::INSPECT_RUN,
        crate::INSPECT_PRODUCER,
        CodexUsage::Defer,
        Some(&snapshot.text),
        None,
        crate::CopilotScope::default(),
    )
    .map_err(|_| Error::InvalidLog)?;
    if output.mcode.is_some_and(|p| p.incomplete_tail) {
        snapshot.complete = snapshot.text.rfind('\n').map_or(0, |end| end + 1);
    }
    if layout == Layout::Codex
        && output.codex.and_then(|diag| diag.source)
            != Some(agent_run_tracker::identity::CODEX_DESKTOP)
    {
        return Err(Error::InvalidLog);
    }
    Ok(())
}
