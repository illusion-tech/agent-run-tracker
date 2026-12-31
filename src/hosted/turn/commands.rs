//! Join a native command notification to one invocation in its owner's window.
//! Neither the command text nor the order of adjacent messages identifies a call.
use super::{Event, Reason, ToolStatus, native_id, usable};
use serde::{Deserialize, de::IgnoredAny};
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
pub(super) struct ResponseItem {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    call_id: Option<String>,
    name: Option<String>,
    namespace: Option<IgnoredAny>,
    status: Option<String>,
    session_id: Option<String>,
    thread_id: Option<String>,
    turn_id: Option<String>,
    root_turn_id: Option<String>,
}

impl ResponseItem {
    fn belongs_to(&self, thread: &str, turn: &str) -> bool {
        self.session_id.as_deref().is_none_or(|s| s == thread)
            && self.thread_id.as_deref().is_none_or(|s| s == thread)
            && self.turn_id.as_deref().is_none_or(|s| s == turn)
            && self.root_turn_id.as_deref().is_none_or(|s| s == turn)
    }
}

#[derive(Deserialize)]
pub(super) struct NativeItem {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) id: Option<String>,
    source: Option<serde_json::Value>,
    process_id: Option<serde_json::Value>,
    call_id: Option<String>,
    status: Option<String>,
    success: Option<bool>,
    #[serde(alias = "exitCode")]
    exit_code: Option<i32>,
}

impl NativeItem {
    fn result(&self) -> Result<ToolStatus, Reason> {
        use ToolStatus::*;
        let mut result = match self.status.as_deref() {
            Some("succeeded" | "success" | "Succeeded") => Succeeded,
            Some("failed" | "error" | "Failed") => Failed,
            Some("cancelled" | "canceled" | "Cancelled") => Cancelled,
            Some("timeout" | "timed_out" | "TimedOut") => TimedOut,
            Some("running" | "queued" | "pending" | "in_progress" | "InProgress") => {
                return Err(Reason::Turn);
            }
            _ => Unknown,
        };
        // A completed item alone proves neither success nor an exit time.
        for ok in [self.success, self.exit_code.map(|c| c == 0)]
            .into_iter()
            .flatten()
        {
            if result == Unknown {
                result = if ok { Succeeded } else { Failed };
            } else if ok != (result == Succeeded) {
                return Err(Reason::Turn);
            }
        }
        Ok(result)
    }
}

#[derive(Default)]
pub(super) struct Index {
    pub(super) code_mode: bool,
    calls: HashMap<String, (u64, ResponseItem)>,
    completed: HashSet<String>,
    ambiguous: HashSet<String>,
}

pub(super) enum Join {
    Call(u64, ToolStatus),
    // The host identifies this nested command, but no native call ID
    // connects it to an outer script. Keep only private selection evidence.
    Activity(String),
}

impl Index {
    pub(super) fn response(&mut self, n: u64, mut r: ResponseItem) {
        let id = match r.kind.as_str() {
            "function_call" | "custom_tool_call" => r.call_id.take(),
            "web_search_call" => r.id.take(),
            "local_shell_call" | "tool_search_call" | "image_generation_call" => {
                r.call_id.take().or(r.id.take())
            }
            _ => None,
        };
        if let Some(id) = id
            && self.calls.insert(id.clone(), (n, r)).is_some()
        {
            self.ambiguous.insert(id);
        }
    }

    fn has_script(&self, thread: &str, turn: &str, from: u64, to: u64) -> bool {
        self.code_mode
            && self.calls.iter().any(|(id, (n, r))| {
                from < *n
                    && *n < to
                    && r.kind == "custom_tool_call"
                    && r.namespace.is_none()
                    && r.name.as_deref() == Some("exec")
                    && r.status.as_deref() == Some("completed")
                    && r.id.as_deref().is_some_and(|id| id.starts_with("ctc_"))
                    && id.starts_with("call_")
                    && id.len() > 5
                    && !self.ambiguous.contains(id)
                    && r.belongs_to(thread, turn)
            })
    }

    pub(super) fn observe(&mut self, event: &Event) {
        if event.kind == "item_completed"
            && let Some(id) = event.item.as_ref().and_then(|i| i.id.as_ref())
            && !self.completed.insert(id.clone())
        {
            self.ambiguous.insert(id.clone());
        }
    }

    pub(super) fn claims(&self, event: &Event, from: Option<u64>, to: Option<u64>) -> bool {
        let id = event
            .item
            .as_ref()
            .filter(|i| i.kind == "CommandExecution")
            .and_then(|i| i.id.as_ref());
        id.and_then(|i| self.calls.get(i)).is_some_and(|&(n, _)| {
            from.is_some_and(|start| start < n) && to.is_none_or(|end| n < end)
        })
    }

    // None means there is no invocation or local activity for this ID in
    // the selection. Contradictory evidence always remains an error.
    pub(super) fn verify(
        &self,
        event: &Event,
        thread: &str,
        turn: &str,
        from: u64,
        to: u64,
        activities: Option<&HashSet<String>>,
    ) -> Result<Option<Join>, Reason> {
        let item = event.item.as_ref().ok_or(Reason::Turn)?;
        let id = item
            .id
            .as_deref()
            .filter(|id| usable(id))
            .ok_or(Reason::Turn)?;
        if event.kind != "item_completed"
            || item.kind != "CommandExecution"
            || event.thread_id.as_deref() != Some(thread)
            || event.session_id.as_deref().is_some_and(|s| s != thread)
            || event.turn_id.as_deref() != Some(turn)
            || event.root_turn_id.as_deref().is_some_and(|s| s != turn)
            || item.call_id.as_deref().is_some_and(|s| s != id)
            || self.ambiguous.contains(id)
        {
            return Err(Reason::Turn);
        }
        let status = item.result()?;
        let Some((n, call)) = self.calls.get(id) else {
            if !activities.is_some_and(|items| items.contains(id)) {
                return Ok(None);
            }
            // Code Mode assigns the nested process its own exec- ID. The
            // same local T3 command is independent evidence of its owner.
            // Never use a process number, time or output to guess a script.
            if !native_id(id, "exec-")
                || item.call_id.is_some()
                || item.source.as_ref().and_then(|s| s.as_str()) != Some("unified_exec_startup")
                || !item
                    .process_id
                    .as_ref()
                    .and_then(|p| p.as_str())
                    .is_some_and(|s| s.parse::<u32>().is_ok())
                || !self.has_script(thread, turn, from, to)
            {
                return Err(Reason::Turn);
            }
            let evidence =
                serde_json::to_string(&(id, &item.process_id, status)).expect("command evidence");
            return Ok(Some(Join::Activity(crate::content_digest(&evidence))));
        };
        if *n <= from
            || *n >= to
            || call.kind != "function_call"
            || call.namespace.is_some()
            || !matches!(
                call.name.as_deref(),
                Some("shell_command" | "shell" | "exec_command")
            )
            || !call.belongs_to(thread, turn)
        {
            return Err(Reason::Turn);
        }
        Ok(Some(Join::Call(*n, status)))
    }
}
