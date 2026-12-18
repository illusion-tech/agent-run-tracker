//! Private, rebuildable watcher state for one Copilot OTel file.
//!
//! The state is a performance and recovery aid, never the accounting ledger.
//! Public facts and claims in the JSONL remain the only source of truth.

use std::collections::BTreeMap;
use std::fs;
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEvidence {
    /// Fingerprint of the generation that holds the evidence.
    pub generation: String,
    /// Physical byte offset inside that generation's file.
    pub offset: u64,
}

impl PendingEvidence {
    /// Whether this evidence lives in `generation`.
    pub fn is_in(&self, generation: &str) -> bool {
        self.generation == generation
    }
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
                vec![PendingEvidence {
                    generation: "generation".into(),
                    offset: 7,
                }],
            )]),
            bindings: BTreeMap::from([("src".into(), "run".into())]),
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path).unwrap(), state);
        let _ = fs::remove_dir_all(dir);
    }
}
