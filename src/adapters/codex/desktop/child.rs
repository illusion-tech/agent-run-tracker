//! The first header belongs to the child. Its copied history starts with
//! the root header, and ends just before the first child ordinal.
use super::{
    DesktopFilter, HistoryHeader, NormalizedUsage, Response, SOURCE_NAME, decode,
    same_desktop_model,
};
use crate::{identity::PublicAnchor, observations::codex_response, outcomes::CodexChildHistory};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{HashMap, HashSet};

const INVALID: &str = "invalid_native_history";

#[derive(Deserialize)]
struct Origin {
    subagent_history_start_ordinal: u64,
    thread_id: Option<String>,
    thread_source: Option<String>,
    source: Option<Source>,
}

#[derive(Deserialize)]
struct Source {
    subagent: Subagent,
}

#[derive(Deserialize)]
struct Subagent {
    thread_spawn: Spawn,
}

#[derive(Deserialize)]
struct Spawn {
    parent_thread_id: String,
    depth: u64,
}

#[derive(Deserialize)]
struct Identity {
    session_id: Option<String>,
    thread_id: Option<String>,
    parent_thread_id: Option<String>,
    response_id: Option<String>,
}

struct Inherited {
    usage: NormalizedUsage,
    model: Option<String>,
    turn: Option<String>,
}

pub(super) struct Prefix {
    root: String,
    child: String,
    first: u64,
    responses: HashMap<String, Inherited>,
    markers: HashSet<String>,
}

impl Prefix {
    pub(super) fn read(
        payload: &RawValue,
        ordinal: Option<u64>,
        filter: &DesktopFilter,
    ) -> Result<Option<Self>, String> {
        let header: HistoryHeader = decode(payload, 0)?;
        let Some(root) = header.forked_from_id else {
            return Ok(None);
        };
        let origin: Origin = decode(payload, 0)?;
        let first = origin.subagent_history_start_ordinal;
        if ordinal != Some(0)
            || first < 2
            || filter.from_ordinal.is_none_or(|from| from < first)
            || header.session_id.as_ref() != Some(&root)
            || header.parent_thread_id.as_ref() != Some(&root)
            || header.id == root
            || header.missing_initial_baseline
            || header.history_base.is_some()
            || header.forked_from_ordinal_exclusive.is_some()
            || origin.thread_id.is_some_and(|t| t != header.id)
            || origin.thread_source.is_some_and(|kind| kind != "subagent")
            || origin.source.is_some_and(|s| {
                let spawn = s.subagent.thread_spawn;
                spawn.parent_thread_id != root || spawn.depth != 1
            })
        {
            return Err(INVALID.into());
        }
        Ok(Some(Self {
            root,
            child: header.id,
            first,
            responses: HashMap::new(),
            markers: HashSet::new(),
        }))
    }

    /// Check identities even outside the requested range. The boundary
    /// cannot rescue a response that names the wrong side of the fork.
    pub(super) fn observe(
        &mut self,
        n: u64,
        kind: &str,
        payload: &RawValue,
    ) -> Result<bool, String> {
        if n == 1 {
            #[derive(Deserialize)]
            struct Root {
                thread_id: Option<String>,
                thread_source: Option<String>,
                source: Option<String>,
                subagent_history_start_ordinal: Option<u64>,
            }
            let parent: HistoryHeader = decode(payload, n)?;
            let origin: Root = decode(payload, n)?;
            if parent.id != self.root
                || parent.session_id.as_ref() != Some(&self.root)
                || parent.parent_thread_id.is_some()
                || !parent.valid_at(n)
                || parent.history_base.is_some()
                || origin.thread_id.is_some_and(|t| t != self.root)
                || origin.thread_source.is_some_and(|s| s != "user")
                || origin.source.is_some_and(|s| s == "subagent")
                || origin.subagent_history_start_ordinal.is_some()
            {
                return Err(INVALID.into());
            }
            return Ok(true);
        }
        let inherited = n < self.first;
        let thread = if inherited { &self.root } else { &self.child };
        let identity: Identity = decode(payload, n)?;
        if kind == "session_meta"
            || identity
                .session_id
                .as_ref()
                .is_some_and(|s| s != &self.root)
            || identity.thread_id.as_ref().is_some_and(|t| t != thread)
            || identity
                .parent_thread_id
                .is_some_and(|p| inherited || p != self.root)
        {
            return Err(INVALID.into());
        }
        if kind == "token_usage_record" {
            let id = identity.response_id.ok_or(INVALID)?;
            if identity.session_id.is_none()
                || identity.thread_id.is_none()
                || id.is_empty()
                || id.trim() != id
                || id.chars().any(char::is_control)
                || id.len() > 512
            {
                return Err(INVALID.into());
            }
            if inherited {
                let row: Response = decode(payload, n)?;
                let usage: NormalizedUsage = row.usage.unwrap_or_default().into();
                usage.validate_subset_invariants()?;
                if let Some(old) = self.responses.get_mut(&id) {
                    if old.usage != usage
                        || old
                            .model
                            .as_ref()
                            .zip(row.model.as_ref())
                            .is_some_and(|(a, b)| !same_desktop_model(a, b))
                        || old
                            .turn
                            .as_ref()
                            .zip(row.turn_id.as_ref())
                            .is_some_and(|(a, b)| a != b)
                    {
                        return Err(INVALID.into());
                    }
                    old.model = old.model.take().or(row.model);
                    old.turn = old.turn.take().or(row.turn_id);
                } else {
                    self.responses.insert(
                        id,
                        Inherited {
                            usage,
                            model: row.model,
                            turn: row.turn_id,
                        },
                    );
                }
            } else if self.responses.contains_key(&id) || self.markers.contains(&id) {
                return Err(INVALID.into());
            }
        }
        if kind == "compacted"
            && let Some(serde_json::Value::String(id)) =
                decode::<super::Compacted>(payload, n)?.compaction_response_id
            && !id.trim().is_empty()
        {
            if inherited {
                self.markers.insert(id);
            } else if self.responses.contains_key(&id) || self.markers.contains(&id) {
                return Err(INVALID.into());
            }
        }
        Ok(inherited)
    }

    pub(super) fn finish(
        self,
        markers: &[(u64, String)],
        filter: &DesktopFilter,
    ) -> CodexChildHistory {
        let mut inherited: Vec<_> = self
            .responses
            .into_iter()
            .map(|(id, row)| {
                let key = codex_response(&self.root, &id);
                let digest = CodexChildHistory::usage(&key, &row.usage);
                (key, digest)
            })
            .collect();
        inherited.sort_unstable();
        let mut compactions: Vec<_> = markers
            .iter()
            .filter(|(n, _)| filter.includes(*n))
            .map(|(_, id)| codex_response(&self.child, id))
            .collect();
        compactions.sort_unstable();
        compactions.dedup();
        CodexChildHistory {
            thread: PublicAnchor::derive(SOURCE_NAME, &self.child),
            first: self.first,
            compactions,
            inherited,
        }
    }
}
